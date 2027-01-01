use super::{Card, Failure, Kind, plan, wallet};
use crate::providers::{Conversation, ProviderKey, ProviderSettings};
use regex_lite::Regex;
use reqwest::{Method, Request, Url, header};
use serde::Deserialize;
use serde_json::Value;
use std::{sync::LazyLock, time::Duration};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum QuotaFormat {
    Zhipu,
    Kimi,
    Opencode,
    Commandcode,
    Minimax,
    Ollama,
    Xiaomi,
    Stepfun,
    Deepseek,
    Moonshot,
    Openrouter,
    Siliconflow,
    Aihubmix,
}

#[derive(Deserialize)]
struct Rule {
    host: String,
    plan: Option<QuotaFormat>,
    wallet: Option<QuotaFormat>,
    path: String,
    prefix: Option<String>,
    required: Option<String>,
    console: Option<String>,
    subscriptions: Option<String>,
    #[serde(default)]
    sign: String,
}

const TABLE: &str = include_str!("../../../../../configs/quota-sources.json");
static RULES: LazyLock<Vec<Rule>> =
    LazyLock::new(|| serde_json::from_str(TABLE).expect("quota source table"));
static KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\$?\{\{?\s*(?:api[_-]?key|key|token)\s*\}?\}").expect("key placeholder")
});
const SUB2_USAGE: &str = "/v1/usage";
const NEW_API_USAGE: &str = "/api/usage/token";
const NEW_API_SELF: &str = "/api/user/self";
const SUB2_PROFILE: &str = "/api/v1/user/profile";
const NEW_API_FIRST: &str = "$data.quota / 500000";

/// Zen has no balance endpoint. A provider gets one informational card,
/// never a request or a history entry. An explicit balance source takes priority.
pub fn balance_notice(p: &ProviderSettings) -> Option<Card> {
    if setting(p, "balanceURL").is_some() {
        return None;
    }
    let rule = RULES
        .iter()
        .find(|r| r.plan == Some(QuotaFormat::Opencode) && r.console.is_some())?;
    let mut zen = false;
    for url in [
        &p.endpoints.chat,
        &p.endpoints.anthropic,
        &p.endpoints.responses,
    ]
    .into_iter()
    .flatten()
    .filter_map(|raw| Url::parse(raw).ok())
    {
        if url.host_str() != Some(&rule.host) {
            continue;
        }
        let mut path = url.path().trim_matches('/').split('/');
        if matches!(path.next(), Some("zen" | "inference")) {
            match path.next() {
                Some("go") => return None,
                Some("custom") => (),
                _ => zen = true,
            }
        }
    }
    let console = rule.console.as_ref()?;
    zen.then(|| Card {
        provider: p.id.clone(),
        name: p.name.clone(),
        kind: "balance".into(),
        see_at: console.clone(),
        error: format!("OpenCode tells no API key its balance. Workspace owners and admins can view Zen credits at {console} under Overview → Credits."),
        ..Card::default()
    })
}

pub struct Source {
    pub request: Request,
    pub sure: bool,
    parser: Parser,
    account_wide: bool,
    separate_credential: bool,
}

enum Parser {
    Plan(QuotaFormat),
    Wallet(QuotaFormat, &'static str),
    Custom { field: String, sub2api: bool },
}

impl Source {
    pub fn of(
        p: &ProviderSettings,
        key: &ProviderKey,
        kind: Kind,
    ) -> Result<Option<Self>, Failure> {
        let bases = p.endpoints_for(key);
        let urls = [bases.chat, bases.anthropic, bases.responses, bases.gemini];
        let mut endpoints = urls.iter().flatten().filter_map(|raw| Url::parse(raw).ok());
        if kind == Kind::Balance
            && let Some(url) = setting(p, "balanceURL")
        {
            return Self::custom(p, key, &url, endpoints).map(Some);
        }
        Ok(endpoints.find_map(|base| Self::standard(p, key, kind, base)))
    }

    fn standard(p: &ProviderSettings, key: &ProviderKey, kind: Kind, base: Url) -> Option<Self> {
        let host = base.host_str()?;
        if base.scheme() != "https" || base.port().is_some() {
            return None;
        }
        let (rule, format) = RULES.iter().find_map(|r| {
            let format = match kind {
                Kind::Plan => r.plan?,
                Kind::Balance => r.wallet?,
            };
            (r.host == host
                && r.prefix.as_ref().is_none_or(|prefix| {
                    base.path() == prefix
                        || base
                            .path()
                            .strip_prefix(prefix)
                            .is_some_and(|part| part.starts_with('/'))
                }))
            .then_some((r, format))
        })?;
        let token = (kind == Kind::Balance && format == QuotaFormat::Aihubmix)
            .then(|| balance_token(p))
            .flatten();
        let url = base
            .join(if token.is_some() {
                NEW_API_SELF
            } else {
                &rule.path
            })
            .ok()?;
        let bare = kind == Kind::Plan && format == QuotaFormat::Zhipu;
        let auth = token.as_deref().map(token_auth).unwrap_or_else(|| {
            if bare {
                key.secret().to_owned()
            } else {
                format!("Bearer {}", key.secret())
            }
        });
        let mut request = request(Method::GET, url);
        request
            .headers_mut()
            .insert(header::AUTHORIZATION, sensitive(&auth).ok()?);
        if format == QuotaFormat::Opencode {
            let mut bytes = [0; 16];
            getrandom::fill(&mut bytes).ok()?;
            let session = format!("{:032x}", u128::from_be_bytes(bytes));
            let session = header::HeaderValue::from_str(&session).ok()?;
            request
                .headers_mut()
                .insert("x-opencode-session", session.clone());
            request
                .headers_mut()
                .insert("x-opencode-session-id", session);
        }
        let parser = match kind {
            Kind::Plan => Parser::Plan(format),
            Kind::Balance => Parser::Wallet(format, rule.sign.as_str()),
        };
        let sure = kind == Kind::Balance
            || rule.prefix.is_some()
            || rule
                .required
                .as_ref()
                .is_some_and(|s| base.path().contains(s));
        Some(Self {
            request,
            sure,
            parser,
            account_wide: token.is_some()
                || (kind == Kind::Balance && format != QuotaFormat::Aihubmix),
            separate_credential: token.is_some(),
        })
    }

    fn custom(
        p: &ProviderSettings,
        key: &ProviderKey,
        raw: &str,
        endpoints: impl Iterator<Item = Url>,
    ) -> Result<Self, Failure> {
        let escaped: String =
            url::form_urlencoded::byte_serialize(key.secret().as_bytes()).collect();
        let neutral =
            Url::parse(&replace(raw, "quota-key-placeholder")).map_err(|_| Failure::Unavailable)?;
        let mut url = Url::parse(&replace(raw, &escaped)).map_err(|_| Failure::Unavailable)?;
        let same_origin = neutral.origin() == url.origin()
            && endpoints
                .into_iter()
                .any(|base| base.origin() == url.origin());
        // The provider's keys and headers are only for a configured API origin.
        // A URL with its own token has an independent credential boundary.
        let token = balance_token(p);
        if (!same_origin && (token.is_none() || KEY.is_match(raw)))
            || !matches!(url.scheme(), "https" | "http")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(Failure::Unavailable);
        }
        let headers = if same_origin {
            p.request_headers(Conversation::default())
        } else {
            Default::default()
        };
        let own_auth = headers.iter().any(|(name, v)| {
            !v.is_empty()
                && (name.eq_ignore_ascii_case("authorization")
                    || name.eq_ignore_ascii_case("cookie"))
        });
        let mut field = setting(p, "balancePath").unwrap_or_default();
        if token.is_none() && !own_auth {
            change_account_path(&mut url, &mut field);
        }
        let path = url.path().trim_end_matches('/');
        let sub2api = path.ends_with(SUB2_USAGE);
        if token.is_some() && (sub2api || path.ends_with(NEW_API_USAGE)) {
            return Err(Failure::Unauthorized);
        }
        if field.is_empty() {
            field = default_field(path).into();
        }
        let method = match setting(p, "balanceMethod")
            .unwrap_or_default()
            .to_ascii_uppercase()
            .as_str()
        {
            "" | "GET" => Method::GET,
            "POST" => Method::POST,
            _ => return Err(Failure::Unavailable),
        };
        let mut request = request(method, url);
        custom_headers(&mut request, p, key, headers, token.as_deref())?;
        Ok(Self {
            request,
            sure: true,
            parser: Parser::Custom { field, sub2api },
            account_wide: token.is_some(),
            separate_credential: token.is_some() || own_auth,
        })
    }

    pub fn uses_separate_credential(&self) -> bool {
        self.separate_credential
    }

    /// Only supplement a plan with usage windows and no plan id. In particular,
    /// the balance parser for this same endpoint never needs another request.
    pub fn command_subscription(&self, body: &Value) -> Option<Request> {
        if !matches!(self.parser, Parser::Plan(QuotaFormat::Commandcode))
            || !super::text(&body["credits"]["planId"]).is_empty()
        {
            return None;
        }
        let rule = RULES
            .iter()
            .find(|r| r.plan == Some(QuotaFormat::Commandcode))?;
        let mut request = self.request.try_clone()?;
        request.url_mut().set_path(rule.subscriptions.as_deref()?);
        Some(request)
    }

    pub fn is_glm(&self) -> bool {
        matches!(self.parser, Parser::Plan(QuotaFormat::Zhipu))
    }

    pub fn glm_team_requests(&self, p: &ProviderSettings) -> Vec<Request> {
        if !self.is_glm() {
            return Vec::new();
        }
        let Some(host) = self.request.url().host_str() else {
            return Vec::new();
        };
        let Some(team_host) = moepie_protocol::vendor::glm_team_origin(host) else {
            return Vec::new();
        };
        let team: Value = p
            .accounts
            .get("zhipuTeam")
            .and_then(|v| serde_json::from_str(v.get()).ok())
            .unwrap_or_default();
        let team_headers = team["org"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .zip(
                team["project"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
            );
        [Some(host), (host != team_host).then_some(team_host)]
            .into_iter()
            .flatten()
            .filter_map(|host| {
                let mut request = self.request.try_clone()?;
                request.url_mut().set_host(Some(host)).ok()?;
                request.url_mut().set_query(Some("type=2"));
                if let Some((org, project)) = team_headers {
                    request
                        .headers_mut()
                        .insert("bigmodel-organization", sensitive(org).ok()?);
                    request
                        .headers_mut()
                        .insert("bigmodel-project", sensitive(project).ok()?);
                    request.headers_mut().insert(
                        "set-language",
                        header::HeaderValue::from_static(
                            if moepie_protocol::vendor::zcode_bigmodel(team_host) {
                                "zh"
                            } else {
                                "en"
                            },
                        ),
                    );
                }
                Some(request)
            })
            .collect()
    }

    pub fn is_stepfun(&self) -> bool {
        matches!(self.parser, Parser::Plan(QuotaFormat::Stepfun))
    }

    pub fn stepfun_partial(&self, body: &Value) -> bool {
        self.is_stepfun() && plan::stepfun_partial(body)
    }

    pub fn has_allowance(&self) -> bool {
        matches!(
            self.parser,
            Parser::Plan(_) | Parser::Custom { sub2api: true, .. }
        )
    }

    pub fn parse(&self, body: &Value) -> Result<Option<Card>, Failure> {
        if !body.is_object()
            || body["success"] == false && !matches!(self.parser, Parser::Plan(QuotaFormat::Zhipu))
        {
            return Err(Failure::Unavailable);
        }
        match &self.parser {
            Parser::Plan(format) => plan::read(*format, body),
            Parser::Wallet(format, sign) => wallet::read(*format, sign, body),
            Parser::Custom { field, sub2api } => wallet::custom(field, *sub2api, body),
        }
        .map(|card| {
            card.map(|mut card| {
                card.wide_balance = self.account_wide
                    || matches!(self.parser, Parser::Custom { sub2api: true, .. })
                        && body["mode"] == "unrestricted";
                card
            })
        })
    }
}

fn custom_headers(
    request: &mut Request,
    p: &ProviderSettings,
    key: &ProviderKey,
    headers: impl IntoIterator<Item = (String, String)>,
    token: Option<&str>,
) -> Result<(), Failure> {
    let h = request.headers_mut();
    if token.is_none() {
        let value = sensitive(key.secret())?;
        match p.auth_header.as_deref() {
            Some("x-api-key") => {
                h.insert("x-api-key", value);
            }
            Some("both") => {
                h.insert("x-api-key", value);
                h.insert(
                    header::AUTHORIZATION,
                    sensitive(&format!("Bearer {}", key.secret()))?,
                );
            }
            _ => {
                h.insert(
                    header::AUTHORIZATION,
                    sensitive(&format!("Bearer {}", key.secret()))?,
                );
            }
        }
    }
    for (name, value) in headers {
        let name =
            header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| Failure::Unavailable)?;
        if matches!(
            name,
            header::HOST
                | header::PROXY_AUTHORIZATION
                | header::CONTENT_LENGTH
                | header::TRANSFER_ENCODING
        ) {
            continue;
        }
        h.insert(name, sensitive(&replace(&value, key.secret()))?);
    }
    if let Some(token) = token {
        h.insert(header::AUTHORIZATION, sensitive(&token_auth(token))?);
    }
    Ok(())
}

fn balance_token(p: &ProviderSettings) -> Option<String> {
    setting(p, "balanceToken").filter(|token| {
        // Compare with every configured key before deciding whether a different
        // origin can receive the token. Preserve independent tokens verbatim.
        let bare = token
            .split_once(' ')
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map_or(token.as_str(), |(_, value)| value.trim());
        p.keys.iter().all(|key| {
            let secret = key.secret().trim();
            secret != bare && secret != token
        })
    })
}

fn token_auth(token: &str) -> String {
    if !token.contains(' ')
        && token.starts_with("eyJ")
        && token.bytes().filter(|b| *b == b'.').count() == 2
    {
        format!("Bearer {token}")
    } else {
        token.to_owned()
    }
}

fn request(method: Method, url: Url) -> Request {
    let mut request = Request::new(method, url);
    *request.timeout_mut() = Some(Duration::from_secs(8));
    let h = request.headers_mut();
    h.insert(
        header::ACCEPT,
        header::HeaderValue::from_static("application/json"),
    );
    h.insert(
        header::ACCEPT_LANGUAGE,
        header::HeaderValue::from_static("en-US,en"),
    );
    request
}

fn sensitive(value: &str) -> Result<header::HeaderValue, Failure> {
    let mut value = header::HeaderValue::from_str(value).map_err(|_| Failure::Unauthorized)?;
    value.set_sensitive(true);
    Ok(value)
}

fn replace(raw: &str, value: &str) -> String {
    KEY.replace_all(raw, |_: &regex_lite::Captures<'_>| value.to_owned())
        .into_owned()
}

fn change_account_path(url: &mut Url, field: &mut String) {
    for (account, key, default) in [
        (NEW_API_SELF, NEW_API_USAGE, NEW_API_FIRST),
        (SUB2_PROFILE, SUB2_USAGE, "$data.balance"),
    ] {
        if let Some(base) = url.path().trim_end_matches('/').strip_suffix(account) {
            let next = format!("{base}{key}");
            url.set_path(&next);
            url.set_query(None);
            if field == default {
                field.clear();
            }
            return;
        }
    }
}

fn default_field(path: &str) -> &str {
    if path.ends_with(NEW_API_SELF) {
        NEW_API_FIRST
    } else if path.ends_with(NEW_API_USAGE) {
        "$data.total_available / 500000"
    } else if path.ends_with(SUB2_PROFILE) {
        "$data.balance"
    } else if path.ends_with(SUB2_USAGE) {
        "$remaining"
    } else if path.ends_with("/dashboard/billing/credit_grants") {
        "$total_available"
    } else {
        ""
    }
}

pub(super) fn setting(p: &ProviderSettings, name: &str) -> Option<String> {
    p.accounts
        .get(name)
        .and_then(|raw| serde_json::from_str::<String>(raw.get()).ok())
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

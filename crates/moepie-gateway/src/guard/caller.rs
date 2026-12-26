//! Metadata is for attribution only. No header can grant a local identity.
use super::{Error, single};
use axum::{
    extract::Request,
    http::{HeaderMap, HeaderValue, Uri},
};
use moepie_core::access::Identity;
use std::{net::IpAddr, sync::Arc};
use url::form_urlencoded;

pub const PAGE: &str = "x-magpie-page-port";
const AGENT: &str = "x-magpie-agent";
const VIA: &str = "x-magpie-via";
const TTL: &str = "x-magpie-claude-cache-ttl";
const SESSION: &str = "x-magpie-session";
const SEARCH: &str = "x-magpie-searching";
const TRAIL: &str = "x-moepie-trail";
const COMPACT: &str = "x-deepseek-harness-compact";

#[derive(Clone)]
pub struct Caller {
    pub peer: IpAddr,
    pub local: bool,
    pub who: Option<Arc<Identity>>,
    pub agent: String,
    pub via: Option<String>,
    pub session: Option<String>,
    pub trail: Vec<String>,
    pub searching: bool,
    pub ttl: Option<String>,
    native: Option<(&'static str, String)>,
    compact: Option<String>,
}

/// Supplied by the Agent registry. Aliases are accepted only when registered.
#[derive(Clone, Default)]
pub struct Agents {
    pub ids: Vec<(String, String)>,
    pub prefixes: Vec<(String, String)>,
}
impl Agents {
    fn known(&self, id: &str) -> Option<&str> {
        self.ids
            .iter()
            .find(|(name, _)| name == id)
            .map(|(_, canonical)| canonical.as_str())
    }
    fn resolve(&self, value: &str) -> String {
        let name = value
            .trim()
            .split(['/', ' '])
            .next()
            .and_then(label)
            .unwrap_or("other");
        let lower = name.to_ascii_lowercase();
        self.known(&lower)
            .or_else(|| {
                self.prefixes
                    .iter()
                    .find(|(p, _)| lower.starts_with(p))
                    .map(|(_, id)| id.as_str())
            })
            .unwrap_or(name)
            .to_owned()
    }
    pub(super) fn take_path(&self, uri: &mut Uri) -> Result<Option<String>, Error> {
        let Some(rest) = uri.path().strip_prefix("/agent/") else {
            return Ok(None);
        };
        let (id, tail) = rest.split_once('/').unwrap_or((rest, ""));
        let Some(agent) = self.known(id) else {
            return Ok(None);
        };
        let mut path = format!("/{tail}");
        if let Some(q) = uri.query() {
            path.push('?');
            path.push_str(q);
        }
        *uri = path.parse().map_err(|_| Error::Forbidden)?;
        Ok(Some(agent.to_owned()))
    }
    fn detect(&self, h: &HeaderMap, hint: Option<&str>) -> String {
        if let Some(id) = hint.and_then(label) {
            return self.resolve(id);
        }
        let ua = value(h, "user-agent");
        if ua.starts_with("Mozilla/") && ua.contains(" Claude/") {
            return "claude-desktop".into();
        }
        if value(h, "x-anthropic-surface").eq_ignore_ascii_case("operon") {
            return "claude-science".into();
        }
        if ua.to_ascii_lowercase().starts_with("cursor") {
            return "cursor-local".into();
        }
        if ["x-codex-window-id", "x-codex-turn-metadata"]
            .iter()
            .any(|key| !value(h, key).is_empty())
            && [ua, value(h, "originator")]
                .iter()
                .any(|s| s.to_ascii_lowercase().starts_with("claude code"))
        {
            return "codex".into();
        }
        self.resolve(ua)
    }
}

pub(super) fn label(v: &str) -> Option<&str> {
    let v = v.trim();
    (!v.is_empty() && v.len() <= 64 && v.bytes().all(|b| b.is_ascii_graphic())).then_some(v)
}
fn value<'a>(h: &'a HeaderMap, key: &str) -> &'a str {
    h.get(key)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .trim()
}
fn bounded(h: &HeaderMap, key: &str) -> Option<String> {
    let s = value(h, key);
    (!s.is_empty()).then(|| s[..s.len().min(128)].to_owned())
}
impl Caller {
    pub(super) fn take(
        h: &mut HeaderMap,
        policy: &super::Policy,
        source: super::Source,
        who: Option<Identity>,
        hint: Option<&str>,
    ) -> Result<Self, Error> {
        let mut agent = policy.agents.detect(h, hint);
        let mut via = None;
        let mut ttl = None;
        let relay = value(h, "user-agent").starts_with("magpie/");
        if relay {
            if let Some(id) = label(value(h, AGENT)) {
                agent = policy.agents.resolve(id);
                via = Some(
                    label(value(h, VIA)).map_or_else(|| source.peer.to_string(), String::from),
                );
            }
            ttl = match value(h, TTL) {
                v @ ("5m" | "1h" | "default") => Some(v.into()),
                _ => None,
            };
        }
        if ttl.is_none() && agent == "claude-desktop" {
            ttl = Some("default".into());
        }
        let mut trail = Vec::new();
        if let Some(raw) = single(h, TRAIL)? {
            for hop in raw.split(',') {
                let id = label(hop).ok_or(Error::Forbidden)?;
                if trail.len() >= 32
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                {
                    return Err(Error::Forbidden);
                }
                trail.push(id.to_owned());
            }
        }
        let native = [
            "x-opencode-session",
            "x-session-affinity",
            "x-session-id",
            "session_id",
            "session-id",
            "x-claude-code-session-id",
            "x-conversation-id",
            "x-deepseek-harness-session-id",
        ]
        .into_iter()
        .find_map(|k| bounded(h, k).map(|v| (k, v)));
        let compact = bounded(h, COMPACT).filter(|v| {
            !matches!(
                v.to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            )
        });
        let searching = relay && !value(h, SEARCH).is_empty();
        let session = bounded(h, SESSION);
        for name in [PAGE, AGENT, VIA, TTL, SEARCH, TRAIL] {
            h.remove(name);
        }
        Ok(Self {
            peer: source.peer,
            local: source.local,
            who: who.map(Arc::new),
            agent,
            via,
            session,
            trail,
            searching,
            ttl,
            native,
            compact,
        })
    }
    /// For a remote gateway only. The attempt loop owns trail checks and append.
    pub fn remote_headers(&self, hostname: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        let mut add = |key: &'static str, v: Option<&str>| {
            if let Some(value) = v.and_then(|s| HeaderValue::try_from(s).ok()) {
                h.insert(key, value);
            }
        };
        add("x-magpie-response-model", Some("vendor"));
        add(SESSION, self.session.as_deref());
        add(TTL, self.ttl.as_deref());
        add(COMPACT, self.compact.as_deref());
        if let Some((name, v)) = &self.native {
            add(name, Some(v));
        }
        add(AGENT, Some(&self.agent));
        add(
            VIA,
            self.via
                .as_deref()
                .or_else(|| hostname.split('.').next().and_then(label)),
        );
        h
    }
}

// Only classify the envelope. Signature and claims belong to the issuer.
fn jwt(value: &str) -> bool {
    let mut parts = value.split('.');
    !value.starts_with("sk-magpie-")
        && (0..3).all(|_| {
            parts.next().is_some_and(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
        })
        && parts.next().is_none()
}

pub(super) struct Credentials {
    pub keys: Vec<String>,
    pub bearer_jwt: bool,
    pub bad_query: bool,
    pub local_placeholder: bool,
}

pub(super) fn credentials(req: &mut Request) -> Result<Credentials, Error> {
    let mut keys = Vec::new();
    let mut bearer_jwt = false;
    let mut local_placeholder = false;
    for name in ["authorization", "x-api-key", "x-goog-api-key"] {
        if let Some(mut v) = single(req.headers(), name)?.map(str::trim) {
            if name == "authorization" {
                if v.eq_ignore_ascii_case("bearer") {
                    continue;
                }
                if let Some((scheme, rest)) = v.split_once(' ')
                    && scheme.eq_ignore_ascii_case("bearer")
                {
                    v = rest.trim();
                    bearer_jwt = jwt(v);
                }
            } else if v.is_empty() {
                // An empty secondary field still disqualifies a token-only request.
                bearer_jwt = false;
            } else if name == "x-api-key" && v == "magpie" {
                local_placeholder = true;
            }
            if !v.is_empty() {
                keys.push(v.to_owned());
            }
        }
    }
    let mut bad_query = false;
    if let Some(raw) = req.uri().query() {
        let mut keep = Vec::new();
        let mut found = false;
        for field in raw.split('&') {
            if let Some((name, v)) = form_urlencoded::parse(field.as_bytes()).next()
                && name == "key"
            {
                if found || matches!(req.uri().path(), "/me" | "/v1/magpie/me") {
                    // Never collect unbounded duplicate credentials. The guard
                    // reports this error only to an admitted source.
                    bad_query = true;
                    continue;
                }
                found = true;
                if v.trim().is_empty() {
                    bearer_jwt = false;
                } else {
                    keys.push(v.trim().to_owned());
                }
            } else {
                keep.push(field);
            }
        }
        if found {
            let mut path = req.uri().path().to_owned();
            if !keep.is_empty() {
                path.push('?');
                path.push_str(&keep.join("&"));
            }
            *req.uri_mut() = path.parse().map_err(|_| Error::Forbidden)?;
        }
    }
    Ok(Credentials {
        bad_query,
        keys,
        bearer_jwt,
        local_placeholder,
    })
}

pub(super) fn scrub(req: &mut Request, oidc: bool) {
    let h = req.headers_mut();
    for name in ["x-api-key", "x-goog-api-key"] {
        if h.contains_key(name) {
            h.insert(name, HeaderValue::from_static("magpie"));
        }
    }
    if !oidc && h.contains_key("authorization") {
        h.insert("authorization", HeaderValue::from_static("Bearer magpie"));
    }
    req.extensions_mut().remove::<axum::extract::OriginalUri>();
}

// Decode one path layer. Preserve literal '+' and reject malformed escapes,
// residual '%' and separators that could change meaning on another pass.
fn decode_path(raw: &str) -> Option<std::borrow::Cow<'_, str>> {
    if !raw.contains('%') {
        return Some(raw.into());
    }
    let mut bytes = Vec::with_capacity(raw.len());
    let mut input = raw.bytes();
    while let Some(b) = input.next() {
        if b == b'%' {
            let high = char::from(input.next()?).to_digit(16)?;
            let low = char::from(input.next()?).to_digit(16)?;
            bytes.push(u8::try_from(high * 16 + low).ok()?);
        } else {
            bytes.push(b);
        }
    }
    Some(String::from_utf8(bytes).ok()?.into())
}
pub fn client_path(path: &str) -> bool {
    let Some(path) = decode_path(path) else {
        return false;
    };
    let p = path.strip_suffix('/').unwrap_or(&path);
    if !p.starts_with('/')
        || p.chars().any(char::is_control)
        || p.contains(['\\', '%', '?', '#'])
        || p[1..].split('/').any(|s| matches!(s, "" | "." | ".."))
    {
        return false;
    }
    [
        "/v1",
        "/v1beta",
        "/models",
        "/chat/completions",
        "/responses",
        "/messages",
        "/images",
        "/embeddings",
        "/rerank",
        "/audio",
        "/videos",
        "/muse-code/models",
        "/backend-api/codex",
        "/alpha/search",
        "/mcp",
        "/me",
    ]
    .iter()
    .any(|pre| {
        p.strip_prefix(pre)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

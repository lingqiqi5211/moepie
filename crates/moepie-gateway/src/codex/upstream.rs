//! Prepared Responses requests. The host resolves the login and platform once.
use super::{Failure, Reply, Transport, Turn, frames};
use crate::plan::{Candidate, Credential};
use axum::http::{HeaderMap, HeaderValue, Method, header};
use moepie_protocol::quirks::{
    self, Rules,
    codex::{Account, Target, VendorOptions},
};
use reqwest::{Request, Response, Url};

pub use moepie_protocol::vendor::CODEX_BASE as BASE;
use moepie_protocol::vendor::{CHATGPT, OPENAI_BASE as API};
pub const PIN: &str = "x-magpie-account";

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Credential,
    Header,
    Address,
    Body,
    Compression,
}

pub struct Login<'a> {
    pub id: &'a str,
    pub token: &'a str,
    pub account: &'a str,
    pub version: &'a str,
    /// OS, architecture and terminal suffix of the sign-in client.
    pub platform: &'a str,
}

pub struct Prepared {
    pub request: Request,
    plain: Option<Vec<u8>>,
    account: String,
    translated: bool,
    fixture: Option<Url>,
}

pub(super) fn target(model: &str) -> Target<'_> {
    Target {
        rules: Rules::new(CHATGPT, "", model),
        account: Account::Codex,
    }
}

pub(crate) fn bearer(token: &str) -> Result<HeaderValue, Error> {
    if token.trim().is_empty() {
        return Err(Error::Credential);
    }
    let mut h = value(&format!("Bearer {token}"))?;
    h.set_sensitive(true);
    Ok(h)
}
fn value(s: &str) -> Result<HeaderValue, Error> {
    HeaderValue::from_str(s).map_err(|_| Error::Header)
}

pub(crate) fn agent<'a>(candidate: &'a Candidate, login: &str) -> Result<&'a str, Error> {
    match &candidate.credential {
        Credential::Account { id, agent, .. } if !id.is_empty() && id == login => Ok(agent),
        _ => Err(Error::Credential),
    }
}

fn semver(s: &str) -> Option<(&str, [u64; 3])> {
    let mut s = s.trim_start_matches(|c: char| !c.is_ascii_digit());
    while !s.is_empty() {
        let mut parts = s.split('.');
        let a = parts.next()?;
        let b = parts.next()?;
        let c = parts.next()?.split(|c: char| !c.is_ascii_digit()).next()?;
        if let (Ok(x), Ok(y), Ok(z)) = (a.parse(), b.parse(), c.parse()) {
            return Some((&s[..a.len() + b.len() + c.len() + 2], [x, y, z]));
        }
        s = s
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .trim_start_matches(|c: char| !c.is_ascii_digit());
    }
    None
}

pub(super) fn sign(h: &mut HeaderMap, login: &Login<'_>, body: &[u8]) -> Result<(), Error> {
    h.insert(header::AUTHORIZATION, bearer(login.token)?);
    h.remove("chatgpt-account-id");
    if !login.account.is_empty() {
        h.insert("chatgpt-account-id", value(login.account)?);
    }
    h.insert(
        "openai-beta",
        HeaderValue::from_static("responses=experimental"),
    );
    let version = h
        .get("version")
        .and_then(|v| v.to_str().ok())
        .and_then(semver)
        .filter(|(_, v)| semver(login.version).is_none_or(|(_, base)| *v > base))
        .map_or(login.version, |(ver, _)| ver);
    let ua = value(&format!("codex_cli_rs/{version} {}", login.platform))?;
    h.insert("version", value(version)?);
    h.insert("originator", HeaderValue::from_static("codex_cli_rs"));
    h.insert(header::USER_AGENT, ua);
    h.remove("session_id");
    h.remove("conversation_id");
    #[derive(serde::Deserialize)]
    struct Session {
        prompt_cache_key: String,
    }
    if let Ok(s) = serde_json::from_slice::<Session>(body)
        && !s.prompt_cache_key.is_empty()
    {
        let key = value(&s.prompt_cache_key)?;
        h.insert("session-id", key.clone());
        h.insert("thread-id", key);
    }
    Ok(())
}

/// A translated account turn. Body has already been encoded as Responses.
pub fn account(
    c: &Candidate,
    login: &Login<'_>,
    incoming: &HeaderMap,
    body: Vec<u8>,
    prompt: &str,
) -> Result<Prepared, Error> {
    if agent(c, login.id)? != "codex" {
        return Err(Error::Credential);
    }
    account_request(&c.row.member.model, login, incoming, body, prompt)
        .and_then(|(req, body)| prepare(req, body, &c.row.key, true))
}

fn account_request(
    model: &str,
    login: &Login<'_>,
    incoming: &HeaderMap,
    body: Vec<u8>,
    prompt: &str,
) -> Result<(Request, Vec<u8>), Error> {
    let t = target(model);
    let body = t
        .for_vendor(body, VendorOptions::default())
        .map_err(|_| Error::Body)?;
    let body = t.account_body(t.ids(body, false), prompt);
    let mut req = Request::new(Method::POST, endpoint());
    let h = req.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    h.insert(
        header::ACCEPT,
        HeaderValue::from_static("text/event-stream"),
    );
    for (name, v) in incoming {
        if quirks::codex_header(name.as_str()) {
            h.append(name, v.clone());
        }
    }
    sign(h, login, &body)?;
    Ok((req, body))
}

pub fn warmup(
    login: &Login<'_>,
    model: &str,
    effort: Option<&str>,
    prompt: &str,
    local: Option<super::host::Loopback>,
) -> Result<Request, Error> {
    let mut body = serde_json::json!({"model": model, "input": "hi"});
    if let Some(effort) = effort {
        body["reasoning"] = serde_json::json!({"effort": effort});
    }
    let (req, body) = account_request(
        model,
        login,
        &HeaderMap::new(),
        serde_json::to_vec(&body).map_err(|_| Error::Body)?,
        prompt,
    )?;
    let mut prepared = prepare(req, body, login.id, true)?;
    if let Some(local) = local {
        prepared.with_loopback(local);
    }
    Ok(prepared.request)
}

pub fn api_key(h: &HeaderMap) -> bool {
    h.get(header::AUTHORIZATION).is_some_and(|v| {
        let b = v.as_bytes();
        b.strip_prefix(b"Bearer ").unwrap_or(b).starts_with(b"sk-")
    })
}

pub struct Relay<'a> {
    pub method: Method,
    pub rest: &'a str,
    pub query: &'a str,
    /// Only the authenticated Codex client's headers. Remove gateway credentials first.
    pub headers: &'a HeaderMap,
}

/// Dispatch and signing must agree on the exact wire path, including escapes.
pub(super) fn relay_url(rest: &str, headers: &HeaderMap) -> Result<(Url, bool), Error> {
    if !rest.starts_with('/')
        || rest.contains(['?', '#', '\\'])
        || rest.chars().any(char::is_control)
        || moepie_core::providers::encoded_separator(rest)
    {
        return Err(Error::Address);
    }
    let api = api_key(headers) && rest != "/models";
    let mut url = Url::parse(if api { API } else { BASE }).map_err(|_| Error::Address)?;
    let path = format!("{}{rest}", url.path());
    url.set_path(&path);
    if url.path() != path {
        return Err(Error::Address);
    }
    Ok((url, api))
}

/// Pass through a native request, optionally replacing the sign-in. Keep Accept.
pub fn relay(
    r: Relay<'_>,
    mut body: Vec<u8>,
    on: Option<(&Candidate, &Login<'_>)>,
) -> Result<Prepared, Error> {
    if r.query.contains('#') || r.query.chars().any(char::is_control) {
        return Err(Error::Address);
    }
    let (mut url, api) = relay_url(r.rest, r.headers)?;
    if !r.query.is_empty() {
        url.set_query(Some(r.query));
    }
    let mut req = Request::new(r.method, url);
    let h = req.headers_mut();
    for (k, v) in r.headers {
        let name = k.as_str();
        if on.is_some() && quirks::codex_login_header(name) {
            continue;
        }
        if matches!(name, "content-type" | "content-encoding")
            || !frames::reserved(name) && !matches!(name, PIN | "accept-encoding" | "x-api-key")
        {
            h.append(k, v.clone());
        }
    }
    // The client's validators refer to the merged list, never the upstream one.
    if r.rest == "/models" && req.method() == Method::GET {
        req.headers_mut().remove(header::IF_NONE_MATCH);
        req.headers_mut().remove(header::IF_MODIFIED_SINCE);
    }
    if !api && r.rest == "/responses" && req.method() == Method::POST {
        let lite = r
            .headers
            .get(quirks::LITE)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"true"));
        body = target("").declare_search(body, lite);
    }
    let mut account = "";
    if let Some((c, login)) = on {
        if api || agent(c, login.id)? != "codex" {
            return Err(Error::Credential);
        }
        account = &c.row.key;
        sign(req.headers_mut(), login, &body)?;
    }
    prepare(req, body, account, false)
}

fn endpoint() -> Url {
    Url::parse(&format!("{BASE}/responses")).unwrap()
}
fn prepare(
    mut request: Request,
    body: Vec<u8>,
    account: &str,
    translated: bool,
) -> Result<Prepared, Error> {
    let enc = request.headers().get(header::CONTENT_ENCODING);
    let plain = if request.method() == Method::POST
        && request.url().as_str().split('?').next() == Some(endpoint().as_str())
        && enc.is_none_or(|v| v.is_empty() || v.as_bytes().eq_ignore_ascii_case(b"identity"))
    {
        let encoded = zstd::bulk::compress(&body, 3).map_err(|_| Error::Compression)?;
        *request.body_mut() = Some(encoded.into());
        request
            .headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("zstd"));
        Some(body)
    } else {
        *request.body_mut() = Some(body.into());
        None
    };
    Ok(Prepared {
        request,
        plain,
        account: account.into(),
        translated,
        fixture: None,
    })
}

impl Prepared {
    pub(super) fn with_loopback(&mut self, local: super::host::Loopback) {
        local.apply(self.request.url_mut());
        let mut endpoint = endpoint();
        local.apply(&mut endpoint);
        self.fixture = Some(endpoint);
    }
    pub(super) fn with_body(&self, body: &[u8]) -> Result<Self, Error> {
        let mut request = self.request.try_clone().ok_or(Error::Body)?;
        if self.plain.is_some() {
            request.headers_mut().remove(header::CONTENT_ENCODING);
        }
        prepare(request, body.to_vec(), &self.account, self.translated)
    }
    pub fn plain(&self) -> Option<&[u8]> {
        self.plain.as_deref()
    }
    /// Transport owns stream eligibility, dial and HTTP fallback. The result
    /// is the ordinary upstream response for limits, hold and delivery.
    pub async fn send<F>(
        self,
        transport: &Transport,
        gateway_key: &str,
        proxy: Option<&str>,
        http: impl FnOnce(Request) -> F,
    ) -> Result<Reply, Failure>
    where
        F: Future<Output = Result<Response, Failure>>,
    {
        self.send_via((transport, None), gateway_key, proxy, http)
            .await
    }
    pub(super) async fn send_via<F, E: From<Failure>>(
        self,
        (transport, policy): (&Transport, Option<super::Policy<'_>>),
        gateway_key: &str,
        proxy: Option<&str>,
        http: impl FnOnce(Request) -> F,
    ) -> Result<Reply, E>
    where
        F: Future<Output = Result<Response, E>>,
    {
        let endpoint = self.fixture.unwrap_or_else(endpoint);
        transport
            .send_via(
                Turn {
                    request: self.request,
                    endpoint: &endpoint,
                    account: &self.account,
                    gateway_key,
                    proxy,
                    translated: self.translated,
                    plain_zstd: self.plain.as_deref(),
                },
                policy,
                http,
            )
            .await
    }
}

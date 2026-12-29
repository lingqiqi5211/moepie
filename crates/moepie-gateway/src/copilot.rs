//! The two Copilot credentials have separate destinations. A session can
//! carry its own inference origin only after the account host validates it.
mod models;
mod quota;
pub use crate::codex::host::Loopback;
pub use models::{ModelList, auto};
pub use quota::Entitlement;

use moepie_core::{
    accounts::copilot::{Auth, Host},
    clock::Timestamp,
    logins::Error,
};
use moepie_protocol::{Protocol, quirks::copilot as wire};
use reqwest::{
    Method, Request, Url,
    header::{HeaderMap, HeaderValue},
};
use serde::Deserialize;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};

pub const ID: &str = "copilot";
pub const AUTO: &str = "auto";

#[derive(Deserialize)]
struct Trade {
    token: String,
    expires_at: i64,
    #[serde(default)]
    endpoints: Endpoints,
}
#[derive(Default, Deserialize)]
struct Endpoints {
    #[serde(default)]
    api: String,
}

pub struct Session {
    base: Url,
    authorization: HeaderValue,
    expires: Timestamp,
    cli: bool,
    refused: AtomicBool,
}

impl Session {
    pub fn exchanged(host: &Host, body: &[u8], now: Timestamp) -> Result<Self, Error> {
        let trade: Trade = serde_json::from_slice(body).map_err(|_| Error::Network)?;
        let expires = Timestamp::from_second(trade.expires_at).map_err(|_| Error::Network)?;
        if expires <= now
            || trade.token.is_empty()
            || !trade.token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(Error::Network);
        }
        let mut authorization = HeaderValue::from_str(&format!("Bearer {}", trade.token))
            .map_err(|_| Error::Network)?;
        authorization.set_sensitive(true);
        Ok(Self {
            base: host
                .session_api(&trade.endpoints.api)
                .map_err(|_| Error::Conflict)?,
            authorization,
            expires,
            cli: false,
            refused: AtomicBool::new(false),
        })
    }

    pub fn cli(auth: &Auth, body: &[u8], expires: Timestamp) -> Result<Self, Error> {
        #[derive(Deserialize)]
        struct User {
            #[serde(default)]
            endpoints: Endpoints,
        }
        let user: User = serde_json::from_slice(body).map_err(|_| Error::Network)?;
        Ok(Self {
            base: auth
                .host()
                .session_api(&user.endpoints.api)
                .map_err(|_| Error::Conflict)?,
            authorization: auth.authorization("Bearer"),
            expires,
            cli: true,
            refused: AtomicBool::new(false),
        })
    }

    pub fn uses_cli(&self) -> bool {
        self.cli
    }

    pub fn fresh(&self, now: Timestamp) -> bool {
        !self.refused.load(Relaxed)
            && now
                .checked_add(Duration::from_secs(120))
                .is_ok_and(|soon| soon < self.expires)
    }

    pub(crate) fn refuse(&self) {
        self.refused.store(true, Relaxed);
    }

    pub fn rejected(&self) -> bool {
        self.refused.load(Relaxed)
    }

    pub fn request(&self, method: Method, segments: &[&str], fixture: Option<Loopback>) -> Request {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("validated Copilot URL")
            .pop_if_empty()
            .extend(segments.iter().copied());
        let mut request = request(method, url, fixture, self.cli);
        request
            .headers_mut()
            .insert("authorization", self.authorization.clone());
        request
    }
}

pub struct Turn {
    pub session: Arc<Session>,
    pub proxy: Option<String>,
    pub fixture: Option<Loopback>,
    pub model: String,
    pub apis: Vec<Protocol>,
    pub pick: Option<Arc<auto::Pick>>,
}

impl Turn {
    pub(crate) fn auto_refusal(&self, body: &[u8]) -> bool {
        self.pick.as_ref().is_some_and(|pick| pick.refuse(body))
    }

    pub(crate) async fn error_reply(&self, mut reply: reqwest::Response) -> reqwest::Response {
        let status = reply.status();
        if !status.is_client_error() && !status.is_server_error() {
            return reply;
        }
        let mut headers = std::mem::take(reply.headers_mut());
        headers.remove("content-length");
        headers.remove("content-encoding");
        let read = async {
            const LIMIT: usize = 64 << 10;
            let mut bytes = Vec::new();
            while let Some(chunk) = reply.chunk().await.ok()? {
                if chunk.len() > LIMIT - bytes.len() {
                    return None;
                }
                bytes.extend_from_slice(&chunk);
            }
            String::from_utf8(bytes).ok()
        };
        let mut text = tokio::time::timeout(Duration::from_secs(2), read)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let bearer = self.session.authorization.to_str().unwrap_or_default();
        if let Some(secret) = bearer.strip_prefix("Bearer ") {
            text = text.replace(secret, "[redacted]");
        }
        if let Some(secret) = self
            .pick
            .as_ref()
            .and_then(|pick| pick.token.as_ref())
            .and_then(|token| token.to_str().ok())
        {
            text = text.replace(secret, "[redacted]");
        }
        let mut filtered = axum::http::Response::new(reqwest::Body::from(text));
        *filtered.status_mut() = status;
        *filtered.headers_mut() = headers;
        filtered.into()
    }

    pub(crate) fn request(&self, dest: Protocol, body: Vec<u8>) -> Result<Request, Error> {
        let path: &[&str] = match dest {
            Protocol::Chat => &["chat", "completions"],
            Protocol::Responses => &["responses"],
            Protocol::Messages => &["v1", "messages"],
            _ => return Err(Error::Unavailable),
        };
        let mut request = self.session.request(Method::POST, path, self.fixture);
        let headers = request.headers_mut();
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        headers.insert(
            "openai-intent",
            HeaderValue::from_static("conversation-panel"),
        );
        if dest == Protocol::Messages {
            headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        }
        if let Some(token) = self.pick.as_ref().and_then(|pick| pick.token.as_ref()) {
            headers.insert("copilot-session-token", token.clone());
        }
        turn_headers(headers, &body);
        *request.body_mut() = Some(body.into());
        Ok(request)
    }
}

pub(crate) fn turn_headers(headers: &mut HeaderMap, body: &[u8]) {
    let initiator = if wire::user_initiated(body) {
        "user"
    } else {
        "agent"
    };
    headers.insert("x-initiator", HeaderValue::from_static(initiator));
    if wire::has_image(body) {
        headers.insert("copilot-vision-request", HeaderValue::from_static("true"));
    } else {
        headers.remove("copilot-vision-request");
    }
}

pub fn exchange_request(auth: &Auth, fixture: Option<Loopback>) -> Request {
    github_request(auth, "copilot_internal/v2/token", fixture, false)
}
pub fn cli_endpoint_request(auth: &Auth, fixture: Option<Loopback>) -> Request {
    let mut request = usage_request_for(auth, fixture, true);
    request
        .headers_mut()
        .insert("authorization", auth.authorization("token"));
    request
}
pub fn usage_request(auth: &Auth, fixture: Option<Loopback>) -> Request {
    usage_request_for(auth, fixture, false)
}
pub fn usage_request_for(auth: &Auth, fixture: Option<Loopback>, cli: bool) -> Request {
    github_request(auth, "copilot_internal/user", fixture, cli)
}
fn github_request(auth: &Auth, path: &str, fixture: Option<Loopback>, cli: bool) -> Request {
    let mut r = request(Method::GET, auth.host().github(path), fixture, cli);
    let scheme = if cli { "Bearer" } else { "token" };
    r.headers_mut()
        .insert("authorization", auth.authorization(scheme));
    r
}

fn request(method: Method, mut url: Url, fixture: Option<Loopback>, cli: bool) -> Request {
    if let Some(local) = fixture {
        local.apply(&mut url);
    }
    let mut r = Request::new(method, url);
    let headers = r.headers_mut();
    headers.insert("accept", HeaderValue::from_static("application/json"));
    for (name, value) in if cli { wire::CLI } else { wire::EDITOR } {
        headers.insert(name, HeaderValue::from_static(value));
    }
    if !cli {
        headers.insert(
            "x-github-api-version",
            HeaderValue::from_static(wire::API_VERSION),
        );
    }
    r
}

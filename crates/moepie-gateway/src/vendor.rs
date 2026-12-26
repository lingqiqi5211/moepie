//! Same-endpoint negotiation is shared across catalogs of one listener.
use crate::send::{Dispatch, SendError};
use crate::state::Credential;
use axum::http::{
    HeaderMap, StatusCode,
    header::{ACCEPT, AUTHORIZATION},
};
use moepie_protocol::{
    Protocol,
    quirks::{self, Auth, Rules},
};
use reqwest::{RequestBuilder, Response};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Clone, Default)]
pub(super) struct Learned(Arc<Mutex<Preferences>>);
#[derive(Clone, Copy)]
enum Preference {
    Header(Auth),
    Coding,
}

#[derive(Default)]
struct Preferences {
    clock: u64,
    entries: HashMap<Credential, (u64, Preference)>,
}

impl Preferences {
    fn get(&mut self, id: &Credential) -> Option<Preference> {
        let (used, value) = self.entries.get_mut(id)?;
        self.clock += 1;
        *used = self.clock;
        Some(*value)
    }

    fn remember(&mut self, id: Credential, value: Preference) {
        self.clock += 1;
        self.entries.insert(id, (self.clock, value));
        if self.entries.len() > 1024 {
            let oldest = self.entries.values().map(|(used, _)| *used).min();
            self.entries.retain(|_, (used, _)| Some(*used) != oldest);
        }
    }
}

pub(super) struct HeaderContext<'a> {
    pub key: Option<&'a str>,
    pub body: &'a [u8],
    pub seed_body: &'a [u8],
    pub zen_free: bool,
    pub sessions: Option<(&'a crate::zen_free::Sessions, &'a str, u64)>,
}

impl<'a> HeaderContext<'a> {
    pub(super) fn new(key: Option<&'a str>, body: &'a [u8]) -> Self {
        Self {
            key,
            body,
            seed_body: body,
            zen_free: false,
            sessions: None,
        }
    }
}

pub(super) fn headers(
    req: RequestBuilder,
    rules: Rules<'_>,
    incoming: &HeaderMap,
    wire: Protocol,
    mut context: HeaderContext<'_>,
) -> RequestBuilder {
    context.zen_free = req
        .try_clone()
        .and_then(|r| r.build().ok())
        .is_some_and(|r| rules.is_zen_free(r.url().path(), false));
    headers_with(req, rules, incoming, wire, context)
}

pub(super) fn messages_headers(map: &mut HeaderMap, incoming: &HeaderMap, relay: bool) {
    let version = incoming
        .get("anthropic-version")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "2023-06-01".parse().unwrap());
    map.insert("anthropic-version", version);
    if relay
        && incoming
            .get("user-agent")
            .is_some_and(|v| v.as_bytes().starts_with(b"claude-cli/"))
    {
        for (k, v) in incoming {
            if quirks::claude_header(k.as_str()) && !quirks::codex_login_header(k.as_str()) {
                map.append(k, v.clone());
            }
        }
    }
}

pub(super) fn headers_with(
    mut req: RequestBuilder,
    rules: Rules<'_>,
    incoming: &HeaderMap,
    wire: Protocol,
    ctx: HeaderContext<'_>,
) -> RequestBuilder {
    let get = |k: &str| {
        incoming
            .get(k)
            .and_then(|s| s.to_str().ok())
            .unwrap_or_default()
    };
    let zen_free = ctx.zen_free;
    let mut map = HeaderMap::new();
    map.insert(
        ACCEPT,
        "application/json, text/event-stream".parse().unwrap(),
    );
    if wire == Protocol::Messages {
        messages_headers(&mut map, incoming, !zen_free);
        let list = rules.betas(
            incoming
                .get_all("anthropic-beta")
                .iter()
                .filter_map(|s| s.to_str().ok()),
            rules.fast(ctx.body),
        );
        if !list.is_empty() {
            req = req.header("anthropic-beta", list.join(","));
        }
    } else if !zen_free
        && matches!(wire, Protocol::Chat | Protocol::Responses)
        && [get("user-agent"), get("originator")].iter().any(|s| {
            let id = s.to_ascii_lowercase();
            id.starts_with("codex") || id.starts_with("acp-extension-codex")
        })
    {
        for (k, v) in incoming {
            if rules.codex_header(wire, k.as_str()) {
                map.append(k, v.clone());
            }
        }
    }
    let client_headers = rules.client_headers();
    if !client_headers.is_empty() {
        for &(k, v) in client_headers {
            map.insert(k, v.parse().unwrap());
        }
        let session_headers = match ctx.sessions {
            Some((sessions, caller_key, now_ms)) => sessions.headers(
                rules,
                incoming,
                crate::zen_free::SessionLookup {
                    caller_key,
                    now_ms,
                    body: ctx.seed_body,
                },
            ),
            None => crate::lineage::headers(rules, incoming, ctx.seed_body),
        };
        for (k, v) in session_headers {
            req = req.header(k, v);
        }
    }
    if let Some(key) = ctx.key {
        let auth = rules.auth(wire);
        if matches!(auth, Auth::Both | Auth::Bearer) {
            req = req.bearer_auth(key);
        }
        req = match auth {
            Auth::Both | Auth::ApiKey => req.header("x-api-key", key),
            Auth::Google => req.header("x-goog-api-key", key),
            Auth::Azure => req.header("api-key", key),
            Auth::Bearer => req,
        };
    }
    map.entry("user-agent")
        .or_insert(axum::http::HeaderValue::from_static(concat!(
            "magpie/",
            env!("CARGO_PKG_VERSION")
        )));
    req.headers(map)
}

pub(super) fn bili(path: &str, incoming: &HeaderMap) -> HeaderMap {
    let mut map = HeaderMap::new();
    if !quirks::bili_header(path, "x-bili-") {
        return map;
    }
    for (k, v) in incoming {
        if quirks::bili_header(path, k.as_str()) {
            map.append(k, v.clone());
        }
    }
    map
}

// Apply once before a possible auth replay. All retries share the bytes.
pub(super) struct Transport {
    envelope: Option<quirks::Envelope>,
    gzip: bool,
    coding: Option<String>,
}
impl Transport {
    pub fn new(rules: Rules<'_>, path: &str) -> Self {
        Self {
            envelope: rules.envelope(),
            gzip: rules.gzip(),
            coding: rules.coding_path(path),
        }
    }
    fn encode(&self, request: &mut reqwest::Request) {
        use axum::http::header::{CONTENT_ENCODING, CONTENT_LENGTH};
        use flate2::{Compression, GzBuilder};
        use std::io::Write;
        let url = request.url();
        if url.scheme() != "https"
            || !self.gzip
            || request
                .headers()
                .get(CONTENT_ENCODING)
                .is_some_and(|h| !h.as_bytes().eq_ignore_ascii_case(b"identity"))
        {
            return;
        }
        let Some(raw) = request
            .body()
            .and_then(reqwest::Body::as_bytes)
            .filter(|bytes| !bytes.is_empty())
        else {
            return;
        };
        let level = if raw.len() > 2 << 20 {
            Compression::fast()
        } else {
            Compression::default()
        };
        let os = if cfg!(windows) {
            10
        } else if cfg!(target_vendor = "apple") {
            19
        } else {
            3
        };
        let mut writer = GzBuilder::new()
            .operating_system(os)
            .write(Vec::with_capacity(raw.len() / 4 + 64), level);
        if writer.write_all(raw).is_ok()
            && let Ok(bytes) = writer.finish()
        {
            *request.body_mut() = Some(bytes.into());
            request.headers_mut().remove(CONTENT_LENGTH);
            request
                .headers_mut()
                .insert(CONTENT_ENCODING, "gzip".parse().unwrap());
        }
    }
}
fn single(request: &mut reqwest::Request, mode: Auth) {
    if mode == Auth::ApiKey {
        request.headers_mut().remove(AUTHORIZATION);
    } else {
        request.headers_mut().remove("x-api-key");
    }
}

// Only read a possible negotiation failure. Return a replayable response
// so the existing error filter still owns diagnostic sanitization and delay.
async fn inspect(mut response: Response, test: fn(u16, &[u8]) -> bool) -> (Response, bool) {
    let status = response.status();
    let mut raw = Vec::new();
    let read = async {
        loop {
            let chunk = match response.chunk().await {
                Ok(None) => return true,
                Ok(Some(chunk)) => chunk,
                Err(_) => return false,
            };
            let take = chunk.len().min(65536 - raw.len());
            raw.extend_from_slice(&chunk[..take]);
            if take < chunk.len() {
                return false;
            }
        }
    };
    // Only EOF proves completeness, even at exactly 64 KiB. Negotiation can
    // use a prefix, but downstream diagnostics must see the read failure.
    let complete = tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .unwrap_or(false);
    let retry = test(status.as_u16(), &raw);
    let body = if complete {
        reqwest::Body::from(raw)
    } else {
        reqwest::Body::wrap_stream(futures_util::stream::iter([
            Ok(raw),
            Err(std::io::Error::other("incomplete negotiation response")),
        ]))
    };
    let mut r = axum::http::Response::new(body);
    *r.headers_mut() = std::mem::take(response.headers_mut());
    r.headers_mut().remove(axum::http::header::CONTENT_LENGTH);
    *r.status_mut() = status;
    (r.into(), retry)
}

#[cfg(test)]
#[path = "../../../tests/unit-rust/src/negotiation.rs"]
mod tests;

impl Learned {
    pub(super) async fn prepared(
        &self,
        id: &str,
        builder: RequestBuilder,
        transport: &Transport,
        dispatch: &Dispatch<'_>,
    ) -> Result<Response, SendError> {
        let (client, request) = builder.build_split();
        let mut request = request.map_err(|_| SendError::Transport)?;
        if let Some(peer) = &dispatch.peer {
            if dispatch.network.is_none() {
                return Err(SendError::Transport);
            }
            peer.prepare(&mut request)?;
            return dispatch.execute(&client, request, None).await;
        }
        transport.encode(&mut request);
        self.negotiate(id, (client, dispatch), request, transport)
            .await
    }
    async fn negotiate(
        &self,
        id: &str,
        (client, dispatch): (reqwest::Client, &Dispatch<'_>),
        mut request: reqwest::Request,
        transport: &Transport,
    ) -> Result<Response, SendError> {
        let coding = &transport.coding;
        let execute = |client, request| dispatch.execute(client, request, transport.envelope);
        let both = request.headers().contains_key(AUTHORIZATION)
            && request.headers().contains_key("x-api-key");
        if !both && coding.is_none() {
            return execute(&client, request).await;
        }
        // Only the gateway's freshly constructed headers reach this point.
        // Take the identity before single() can remove either credential.
        let headers = request.headers();
        let key = headers
            .get("x-api-key")
            .map(|v| v.as_bytes())
            .or_else(|| {
                headers
                    .get(AUTHORIZATION)?
                    .as_bytes()
                    .strip_prefix(b"Bearer ")
            })
            .unwrap_or_default();
        let id = Credential::new(id, key, request.url());
        let preference = self.0.lock().unwrap().get(&id);
        if both && let Some(Preference::Header(mode)) = preference {
            single(&mut request, mode);
            return execute(&client, request).await;
        }
        if let (Some(Preference::Coding), Some(path)) = (preference, coding) {
            request.url_mut().set_path(path);
            return execute(&client, request).await;
        }
        // Request bodies here are Bytes. Cloning shares the same allocation.
        let first = execute(&client, request.try_clone().expect("buffered request")).await?;
        if first.status() == StatusCode::UNAUTHORIZED && both {
            let (first, retry) = inspect(first, quirks::both_refused).await;
            if !retry {
                return Ok(first);
            }
            for mode in [Auth::ApiKey, Auth::Bearer] {
                let mut attempt = request.try_clone().expect("buffered request");
                single(&mut attempt, mode);
                let r = execute(&client, attempt).await?;
                if !matches!(r.status().as_u16(), 401 | 403) {
                    self.0
                        .lock()
                        .unwrap()
                        .remember(id, Preference::Header(mode));
                    return Ok(r);
                }
                if mode == Auth::Bearer {
                    return Ok(r);
                }
            }
            unreachable!()
        }
        if first.status() == StatusCode::TOO_MANY_REQUESTS
            && let Some(path) = coding
        {
            let (first, retry) = inspect(first, quirks::coding_refused).await;
            if retry {
                request.url_mut().set_path(path);
                if let Ok(r) = execute(&client, request).await
                    && r.status().is_success()
                {
                    self.0.lock().unwrap().remember(id, Preference::Coding);
                    return Ok(r);
                }
            }
            return Ok(first);
        }
        Ok(first)
    }
}

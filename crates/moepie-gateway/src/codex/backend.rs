//! Backend paths go through the same caller, body intake and generation as a
//! Responses turn. A socket keeps just the entry point, never a pinned frame.
use super::{
    compact::Buffered,
    dispatch, frames,
    routes::{self, Decision, Endpoint, Refusal},
    seals::Requirements,
    upstream,
};
use crate::{
    Gateway, body, chat,
    guard::Caller,
    live::{Frame, ReadingScope},
    send::Dispatch,
};
use axum::{
    body::{Body, Bytes},
    extract::{ConnectInfo, FromRequestParts, Request, State, WebSocketUpgrade},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use moepie_protocol::Protocol;
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

#[derive(Default, Clone)]
pub(crate) enum Entry {
    #[default]
    Other,
    Socket,
    Planned,
    Compact(String),
    Relay {
        query: String,
        compact: bool,
    },
}
impl Entry {
    pub fn backend(&self) -> bool {
        !matches!(self, Self::Other)
    }
    pub fn compact(&self) -> bool {
        matches!(self, Self::Compact(_) | Self::Relay { compact: true, .. })
    }
    pub fn resign(
        &self,
        incoming: &HeaderMap,
        body: Vec<u8>,
        login: (&crate::plan::Candidate, &upstream::Login<'_>),
    ) -> Result<upstream::Prepared, upstream::Error> {
        let mut headers = incoming.clone();
        clean(&mut headers);
        let (rest, query) = self.path();
        upstream::relay(
            upstream::Relay {
                method: Method::POST,
                rest,
                query,
                headers: &headers,
            },
            upstream::target(&login.0.row.member.model).ids(body, false),
            Some(login),
        )
    }
    pub fn path(&self) -> (&'static str, &str) {
        let query = match self {
            Self::Compact(q) | Self::Relay { query: q, .. } => q.as_str(),
            _ => "",
        };
        (
            if self.compact() {
                "/responses/compact"
            } else {
                "/responses"
            },
            query,
        )
    }
}
fn error(status: StatusCode, reason: &str) -> Response {
    crate::failure(status, reason, Protocol::Responses)
}
fn refuse(Refusal(status, why): Refusal) -> Response {
    error(status, why)
}
fn restricted(g: &Gateway) -> bool {
    g.identity.as_deref().is_some_and(|who| who.restricted())
}
pub(crate) fn clean(headers: &mut HeaderMap) {
    let private: Vec<_> = headers
        .keys()
        .filter(|k| k.as_str().starts_with("x-magpie-") || k.as_str().starts_with("x-moepie-"))
        .cloned()
        .collect();
    for k in private {
        headers.remove(k);
    }
    for k in ["cookie", "x-api-key", "x-goog-api-key", "origin", "referer"] {
        headers.remove(k);
    }
    if headers
        .get(header::AUTHORIZATION)
        .is_some_and(|v| v == "Bearer magpie")
    {
        headers.remove(header::AUTHORIZATION);
    }
}
#[derive(Clone)]
pub(crate) struct ClientLogin(pub axum::http::HeaderValue);

pub(crate) async fn handler(
    State(mut g): State<Gateway>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    axum::Extension(reader): axum::Extension<body::Reader>,
    req: Request,
) -> Response {
    let uri = req.uri().clone();
    let endpoint = match routes::endpoint(req.method(), uri.path(), req.headers()) {
        Ok(e) => e,
        Err(e) => return refuse(e),
    };
    let (req, decoded) = match endpoint {
        Endpoint::Responses | Endpoint::Search | Endpoint::Compact => {
            match reader.prepare(req).await {
                Ok((req, bytes)) => (req, Some(bytes)),
                Err(e) => return e.into_response(),
            }
        }
        _ => (req, None),
    };
    let (mut parts, body) = req.into_parts();
    let Some(caller) = parts.extensions.get::<Caller>() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    g = g.for_caller(caller);
    if endpoint == Endpoint::Socket {
        g.backend = Entry::Socket;
        let replay = parts
            .extensions
            .remove::<crate::guard::Replay>()
            .map(axum::Extension);
        let ws = WebSocketUpgrade::from_request_parts(&mut parts, &()).await;
        return crate::socket::upgrade(
            State(g),
            axum::Extension(reader),
            replay,
            parts.headers,
            ws,
        )
        .await;
    }
    if let Some(ClientLogin(login)) = parts.extensions.remove::<ClientLogin>() {
        parts.headers.insert(header::AUTHORIZATION, login);
    }
    let bytes = match decoded {
        Some(bytes) => bytes,
        None => match reader.read(&mut parts.headers, body).await {
            Ok(v) => v,
            Err(e) => return e.into_response(),
        },
    };
    match endpoint {
        Endpoint::Models => models_reply(&g, parts.headers, &parts.uri).await,
        Endpoint::Relay(rest) => {
            relay(
                &g,
                parts.method,
                rest,
                parts.uri.query().unwrap_or_default(),
                (parts.headers, bytes),
            )
            .await
        }
        other => {
            inference(
                g,
                peer.ip(),
                parts.headers,
                bytes,
                (other, parts.uri.query().unwrap_or_default(), None),
            )
            .await
        }
    }
}

// ViaSignedIn prefers the signed-in account's proxy. The current host
// exposes only provider proxies, so use that fallback for every direct path.
pub(crate) fn proxy(frame: &Frame) -> Option<&str> {
    frame.generation.providers.get("codex")?.proxy.as_deref()
}

async fn upstream_request(
    g: &Gateway,
    frame: &Frame,
    relay: upstream::Relay<'_>,
    bytes: Bytes,
) -> Result<reqwest::Response, Response> {
    if frame.network.is_none() {
        return Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Codex transport unavailable",
        ));
    }
    let req = upstream::relay(relay, bytes.to_vec(), None)
        .map_err(|_| error(StatusCode::BAD_REQUEST, "Invalid Codex request"))?;
    execute(g, frame, req, Duration::from_secs(60))
        .await
        .map_err(|_| error(StatusCode::BAD_GATEWAY, "cannot reach Codex"))
}
pub(super) async fn execute(
    g: &Gateway,
    frame: &Frame,
    req: upstream::Prepared,
    timeout: Duration,
) -> Result<reqwest::Response, crate::send::SendError> {
    let dispatch = Dispatch {
        peer: None,
        health: &g.listener.health,
        network: frame.network.as_deref(),
        proxy: proxy(frame),
        tls: Default::default(),
        deadline: tokio::time::Instant::now() + timeout,
        permit: None,
    };
    dispatch::send(g, &dispatch, req).await
}
async fn relay(
    g: &Gateway,
    method: Method,
    rest: &str,
    query: &str,
    (mut headers, bytes): (HeaderMap, Bytes),
) -> Response {
    if restricted(g) {
        return error(StatusCode::FORBIDDEN, "no permitted Codex relay");
    }
    clean(&mut headers);
    let frame = g.pin();
    let relay = upstream::Relay {
        method,
        rest,
        query,
        headers: &headers,
    };
    let mut r = match upstream_request(g, &frame, relay, bytes).await {
        Ok(r) => r,
        Err(r) => return r,
    };
    if r.status().is_redirection() {
        return error(StatusCode::BAD_GATEWAY, "unexpected provider status");
    }
    let mut out = Response::builder().status(r.status());
    let mut h = std::mem::take(r.headers_mut());
    clean(&mut h);
    if h.contains_key("x-models-etag") {
        catalog(g, &headers, query).options.tag_headers(&mut h);
    }
    for (k, v) in &h {
        if !matches!(k.as_str(), "set-cookie" | "authorization")
            && (!frames::reserved(k.as_str())
                || matches!(k.as_str(), "content-type" | "content-encoding"))
        {
            out = out.header(k, v);
        }
    }
    out.body(Body::from_stream(r.bytes_stream())).unwrap()
}

pub(crate) fn response(b: Buffered) -> Response {
    let mut r = Response::builder().status(b.status);
    for (k, v) in &b.headers {
        if matches!(
            k.as_str(),
            "content-type" | "etag" | "cache-control" | "retry-after"
        ) {
            r = r.header(k, v);
        }
    }
    r.body(Body::from(b.body)).unwrap()
}
fn catalog(g: &Gateway, headers: &HeaderMap, query: &str) -> super::host::Catalog {
    let scope = g.identity.as_deref().map_or("", |id| id.key_id.as_str());
    g.services()
        .accounts
        .as_ref()
        .map(|a| a.catalog(scope, headers, query))
        .unwrap_or_default()
}
async fn models_reply(g: &Gateway, mut headers: HeaderMap, uri: &Uri) -> Response {
    let f = g.pin();
    let Some(data) = f
        .account_readings(g.services().accounts.as_deref(), g.services().clock.now())
        .await
    else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "account directory unavailable",
        );
    };
    let query = uri.query().unwrap_or_default();
    clean(&mut headers);
    let mut cfg = catalog(g, &headers, query);
    let visible = super::listing::visible(g, &f, &data, &mut cfg);
    let native = if restricted(g) || !headers.contains_key(header::AUTHORIZATION) {
        None
    } else {
        let relay = upstream::Relay {
            method: Method::GET,
            rest: "/models",
            query,
            headers: &headers,
        };
        super::model_cache::read(g, &f, relay).await
    };
    response(
        cfg.options
            .reply_with(native.as_deref(), cfg.cached, &visible, |slug| {
                !f.generation.groups.model_disabled("codex", slug)
            }),
    )
}

pub(crate) async fn socket(
    g: Gateway,
    peer: IpAddr,
    h: HeaderMap,
    b: Bytes,
    id: Option<[u8; 32]>,
) -> Response {
    if !matches!(g.backend, Entry::Socket) {
        return chat::turn(g, peer, h, b, id).await;
    }
    inference(g, peer, h, b, (Endpoint::Responses, "", id)).await
}

async fn dispatch_pool<'a>(
    g: &'a Gateway,
    f: &Frame,
    h: &HeaderMap,
    model: &str,
    search: bool,
) -> Option<routes::Pool<'a>> {
    let disabled = f.generation.groups.model_disabled("codex", model);
    let restricted = restricted(g);
    // Only a native, unrestricted sign-in can choose relay based on local
    // credit policy. The planner owns all upstream usage reads after admission.
    let scope = if !restricted
        && !upstream::api_key(h)
        && !model.is_empty()
        && !model.contains('/')
        && (search || !disabled)
    {
        ReadingScope::CodexPolicy
    } else {
        ReadingScope::Directory
    };
    let host = g.services().accounts.as_deref();
    let data = f
        .route_readings(host, g.services().clock.now(), scope)
        .await?;
    let signed = host.map_or("", |a| a.signed_in());
    let accounts = data.accounts.get("codex");
    let listed = f
        .generation
        .groups
        .lookup(&format!("codex/{model}"))
        .is_some();
    // An unreadable policy removes the managed rows. Do not mistake that for
    // an unconfigured model and relay a turn that might spend paid credits.
    if listed
        && matches!(scope, ReadingScope::CodexPolicy)
        && data.unavailable_accounts.contains("codex")
    {
        return None;
    }
    let resolved = listed && accounts.is_some_and(|a| a.iter().any(|v| v.agent == "codex"));
    Some(routes::Pool {
        signed_in: signed,
        resolved,
        restricted,
        held_known: accounts.is_some_and(|a| a.iter().any(|v| v.disabled && v.id == signed)),
        alternatives: accounts.is_some_and(|a| {
            a.iter()
                .filter(|v| v.agent == "codex" && !v.disabled)
                .count()
                > 1
        }),
        capped: data.caps.keys().any(|s| s.starts_with("codex@")),
        disabled,
        ..Default::default()
    })
}

async fn inference(
    mut g: Gateway,
    peer: IpAddr,
    h: HeaderMap,
    body: Bytes,
    (path, query, id): (Endpoint<'_>, &str, Option<[u8; 32]>),
) -> Response {
    let f = g.pin();
    let parsed = moepie_protocol::chat::Request::parse(&body);
    let model = parsed.as_ref().map_or("", |p| p.model.as_str());
    let compact = path == Endpoint::Compact;
    let search = path == Endpoint::Search;
    let Some(mut pool) = dispatch_pool(&g, &f, &h, model, search).await else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "account directory unavailable",
        );
    };
    let host = g.services().accounts.as_deref();
    let scope = g.identity.as_deref().map_or("", |id| id.key_id.as_str());
    let req = Requirements::inspect(&body, |d| host?.evidence()?.writer(scope, d));
    pool.checkpoint = req.writer.is_some();
    let decision = match pool.decide(path, &h, model) {
        Ok(d) => d,
        Err(e) => return refuse(e),
    };
    if search {
        return match decision {
            Decision::Relay => relay(&g, Method::POST, "/alpha/search", query, (h, body)).await,
            _ => error(StatusCode::NOT_IMPLEMENTED, "routed search unavailable"),
        };
    }
    let name = match decision {
        Decision::Plan(id) => {
            g.backend = Entry::Planned;
            id
        }
        Decision::Compact
            if !upstream::api_key(&h)
                && (pool.restricted
                    || pool.resolved
                        && (pool.checkpoint
                            || pool.capped
                            || pool.held_known
                            || h.contains_key(upstream::PIN))) =>
        {
            g.backend = Entry::Compact(query.into());
            format!("codex/{model}")
        }
        _ => {
            if pool.restricted || pool.checkpoint || h.contains_key(upstream::PIN) {
                return error(StatusCode::FORBIDDEN, "no permitted Codex relay");
            }
            if f.network.is_none() {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Codex transport unavailable",
                );
            }
            g.backend = Entry::Relay {
                query: query.into(),
                compact,
            };
            model.to_owned()
        }
    };
    let body = match parsed {
        Some(input) if input.model != name || matches!(g.backend, Entry::Relay { .. }) => {
            Bytes::from(input.upstream(&name))
        }
        _ => body,
    };
    g.source = Arc::new(move || f.clone());
    chat::turn(g, peer, h, body, id).await
}

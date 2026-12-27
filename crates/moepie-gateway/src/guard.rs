//! Install outside route selection, including unsupported methods and paths.
//! The listener shares Throttle across settings generations. No application
//! fields or provider credentials are needed here.
#[path = "guard/allow.rs"]
pub mod allow;
#[path = "guard/caller.rs"]
pub mod caller;
#[path = "guard/origin.rs"]
pub mod origin;
#[path = "guard/throttle.rs"]
pub mod throttle;

use allow::{Allow, Destination, Wsl};
use axum::{
    Router,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
pub use caller::Caller;
use moepie_core::{
    access::{Denied, Identity, KeyStore},
    clock::Clock,
    gateway_settings::GatewaySettings,
};
use origin::{Check, Origin};
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
use throttle::{Screen, Throttle};
use tokio::time::Instant;

pub type OwnLookup =
    Arc<dyn Fn() -> futures_util::future::BoxFuture<'static, allow::Interfaces> + Send + Sync>;

#[derive(Clone)]
pub struct Policy {
    pub shared: bool,
    pub trust_proxy: bool,
    pub windows: bool,
    pub allow: Allow,
    pub own: Vec<IpAddr>,
    pub lookup: Option<OwnLookup>,
    pub hosts: Vec<String>,
    pub origins: Vec<Origin>,
    pub wsl: Option<Wsl>,
    pub agents: caller::Agents,
}
impl Policy {
    /// Supply the last valid settings, or None on a cold read failure. The
    /// listener adds its own trusted host names and platform information.
    pub fn new(settings: Option<&GatewaySettings>, env_ips: &str) -> Self {
        Self {
            shared: settings.is_some_and(|s| s.lan),
            trust_proxy: false,
            windows: cfg!(windows),
            allow: Allow::new(settings.map(|s| s.allow_ips.as_slice()), env_ips),
            own: vec![],
            lookup: None,
            hosts: vec![],
            origins: settings
                .into_iter()
                .flat_map(|s| &s.cors_origins)
                .filter(|s| !s.trim().is_empty())
                .map(|s| Origin::configured(s))
                .collect::<Option<Vec<_>>>()
                .unwrap_or_default(),
            wsl: None,
            agents: caller::Agents::default(),
        }
    }
    /// A failed live observation must not fall back to stale addresses.
    pub async fn outbound_addresses(&self) -> Arc<[IpAddr]> {
        match &self.lookup {
            Some(lookup) => lookup().await.outbound(),
            None => Arc::from(self.own.as_slice()),
        }
    }
    async fn permits(&self, peer: IpAddr) -> bool {
        if !self.shared {
            return false;
        }
        if self.allow.permits(peer, &self.own) {
            return true;
        }
        match &self.lookup {
            Some(lookup) => lookup().await.contains(peer),
            None => false,
        }
    }
    fn source(&self, req: &Request) -> Result<Source, Error> {
        let peer = req
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .ok_or(Error::Forbidden)?
            .0
            .ip()
            .to_canonical();
        let page = req.headers().contains_key(caller::PAGE);
        let proxy = allow::forwarded(req.headers());
        let local = peer.is_loopback()
            && !page
            && (!proxy || self.trust_proxy && self.allow.unrestricted());
        if peer.is_unspecified() || peer.is_multicast() {
            return Err(Error::Forbidden);
        }
        Ok(Source {
            peer,
            local,
            wsl: (!page && !proxy)
                .then(|| req.extensions().get::<Destination>().copied())
                .flatten(),
        })
    }
}
struct Source {
    peer: IpAddr,
    local: bool,
    wsl: Option<Destination>,
}

#[derive(Clone)]
pub struct Guard {
    pub policy: Arc<Policy>,
    pub keys: KeyStore,
    pub clock: Arc<dyn Clock>,
    pub throttle: Arc<Throttle>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Forbidden,
    BadRequest,
    Unauthorized,
    Throttled(u64),
    Unavailable,
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        self.reply(moepie_protocol::Protocol::Chat)
    }
}
impl Error {
    fn reply(self, client: moepie_protocol::Protocol) -> Response {
        let (status, message) = match self {
            Self::Forbidden => (StatusCode::FORBIDDEN, "gateway access denied"),
            Self::BadRequest => (StatusCode::BAD_REQUEST, "send the gateway key in a header"),
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "send an enabled gateway key"),
            Self::Throttled(_) => (
                StatusCode::TOO_MANY_REQUESTS,
                "too many failed authentications",
            ),
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "gateway key check unavailable",
            ),
        };
        let mut reply = crate::failure(status, message, client);
        if let Self::Throttled(wait) = self {
            reply.headers_mut().insert("retry-after", wait.into());
        }
        reply
    }
}
fn single<'a>(h: &'a HeaderMap, key: &str) -> Result<Option<&'a str>, Error> {
    let mut values = h.get_all(key).iter();
    let first = values
        .next()
        .map(|v| v.to_str())
        .transpose()
        .map_err(|_| Error::Forbidden)?;
    if values.next().is_some() {
        return Err(Error::Forbidden);
    }
    Ok(first)
}

fn exchange(req: &Request) -> bool {
    req.method() == Method::POST && req.uri().path() == "/v1/magpie/keys/oidc"
}

fn public_page(req: &Request) -> bool {
    req.uri().path() == "/me" && matches!(*req.method(), Method::GET | Method::HEAD)
}

impl Guard {
    /// A fallback service puts prefix removal before axum's path matching.
    pub fn wrap(self, routes: Router) -> Router {
        Self::follow(routes, tokio::sync::watch::channel(self).1)
    }
    /// Take one snapshot before inspecting any part of the request. Keep the
    /// fallback outside the router so Agent path rewriting precedes matching.
    pub fn follow(routes: Router, current: tokio::sync::watch::Receiver<Self>) -> Router {
        Router::new()
            .fallback_service(routes.layer(middleware::from_fn(read_only)))
            .layer(middleware::from_fn_with_state(current, enter))
    }
    async fn check(&self, keys: Vec<String>, required: bool) -> Result<Option<Identity>, Error> {
        let permit = if required {
            match self.throttle.screen(Instant::now(), &self.keys, &keys)? {
                Screen::Ordinary => None,
                Screen::Collect => {
                    let permit = self.throttle.snapshot().await;
                    // Another reader may have published a filter. A known hit
                    // can release the permit before checking the live file.
                    let next = self.throttle.screen(Instant::now(), &self.keys, &keys)?;
                    matches!(next, Screen::Collect).then_some(permit)
                }
                Screen::Hit => self.throttle.try_snapshot(),
            }
        } else {
            None
        };
        let collect = permit.is_some();
        let (result, permit, hints) = if keys.is_empty() && !collect {
            (Ok(None), None, None)
        } else {
            let store = self.keys.clone();
            let clock = self.clock.clone();
            tokio::task::spawn_blocking(move || {
                let (result, hints) = store.check_request(&keys, clock.now(), collect);
                (result, permit, hints)
            })
            .await
            .map_err(|_| Error::Unavailable)?
        };
        if required && !matches!(result, Ok(Some(_))) {
            let delay = self.throttle.record(Instant::now(), hints);
            drop(permit);
            return Err(delay.map_or(Error::Unauthorized, Error::Throttled));
        }
        result.map_err(|e| match e {
            Denied::Unreadable => Error::Unavailable,
            Denied::Unknown | Denied::Refused(_) => Error::Unauthorized,
        })
    }
    #[doc(hidden)]
    pub async fn authorize(&self, req: &mut Request) -> Result<origin::Cors, Error> {
        let policy = &self.policy;
        // Inspect the original authority before rewriting the path. Format
        // even an early denial using the protocol of the rewritten route.
        let page = Check::inspect(req.uri(), req.headers(), policy);
        let path_agent = policy.agents.take_path(req.uri_mut())?;
        let page = page?;
        let mut source = policy.source(req)?;
        let caller::Credentials {
            mut keys,
            mut bearer_jwt,
            local_placeholder,
            bad_query,
        } = caller::credentials(req)?;
        let wsl = source.wsl.and_then(|dest| {
            policy
                .wsl
                .as_ref()?
                .consume(source.peer, dest, &mut keys, &mut bearer_jwt)
        });
        let peer_login =
            wsl.is_none() && source.local && req.uri().path().starts_with("/backend-api/codex/");
        source.local |= wsl.is_some();
        if !source.local && !policy.permits(source.peer).await {
            return Err(Error::Forbidden);
        }
        if bad_query {
            return Err(Error::BadRequest);
        }
        let public = !source.local && public_page(req);
        let oidc = exchange(req);
        let keep_token = oidc
            && bearer_jwt
            && (keys.len() == 1 || source.local && local_placeholder && keys.len() == 2);
        let (result, placeholder) = if public || keep_token {
            (Ok(None), wsl)
        } else {
            let hint = wsl
                .filter(|agent| !agent.is_empty())
                .or_else(|| keys.first()?.strip_prefix("magpie-").map(str::to_owned));
            (self.check(keys, !source.local).await, hint)
        };
        let keyed = matches!(result, Ok(Some(_)));
        if source.local && page.rebound && !keyed {
            return Err(Error::Forbidden);
        }
        let who = result?;
        if oidc && !keep_token && !keyed {
            return Err(Error::Unauthorized);
        }
        let cors = page.cors(req.method(), req.headers(), keyed)?;
        if who.as_ref().is_some_and(|id| id.browser)
            && !(req.method() == Method::GET && req.uri().path() == "/v1/magpie/browser/extension")
        {
            return Err(Error::Forbidden);
        }
        let hint = path_agent
            .as_deref()
            .or(if keyed { None } else { placeholder.as_deref() });
        let caller = Caller::take(req.headers_mut(), policy, source, who, hint)?;
        // Only an unkeyed local Codex client may supply its own upstream login.
        // Keep the ordinary header map scrubbed, including for route fallbacks.
        if peer_login
            && !keyed
            && let Some(login) = req.headers().get("authorization").cloned()
        {
            req.extensions_mut()
                .insert(crate::codex::backend::ClientLogin(login));
        }
        caller::scrub(req, keep_token);
        req.extensions_mut().insert(caller);
        Ok(cors)
    }
}
/// Private, connection-scoped evidence. The scrubbed headers alone cannot
/// prove WSL origin again, or distinguish a real key from a placeholder.
#[derive(Clone)]
pub(crate) struct Replay {
    current: tokio::sync::watch::Receiver<Guard>,
    uri: axum::http::Uri,
    headers: HeaderMap,
    peer: ConnectInfo<SocketAddr>,
    destination: Option<Destination>,
    original: Caller,
}
impl Replay {
    pub(crate) async fn turn(&self) -> Result<axum::http::request::Parts, Error> {
        let mut req = Request::new(axum::body::Body::empty());
        *req.method_mut() = Method::POST;
        *req.uri_mut() = self.uri.clone();
        *req.headers_mut() = self.headers.clone();
        req.extensions_mut().insert(self.peer);
        if let Some(dest) = self.destination {
            req.extensions_mut().insert(dest);
        }
        let guard = self.current.borrow().clone();
        let cors = guard.authorize(&mut req).await?;
        let caller = req
            .extensions_mut()
            .get_mut::<Caller>()
            .ok_or(Error::Forbidden)?;
        // A deleted custom key must not turn into an anonymous local request.
        if cors.needs_key || (self.original.who.is_some() && caller.who.is_none()) {
            return Err(Error::Unauthorized);
        }
        if caller.who.as_ref().is_some_and(|id| id.read_only) {
            return Err(Error::Forbidden);
        }
        // Source and permissions are live. Attribution belongs to the
        // handshake even if a registry alias changes while connected.
        caller.agent.clone_from(&self.original.agent);
        caller.trail.clone_from(&self.original.trail);
        caller.session.clone_from(&self.original.session);
        Ok(req.into_parts().0)
    }
}

// Run after agent-prefix rewriting and route selection, before body intake.
// A fallback has no matched pattern. New routes and methods start denied.
async fn read_only(mut req: Request, next: Next) -> Response {
    let restricted = req
        .extensions()
        .get::<Caller>()
        .and_then(|c| c.who.as_ref())
        .filter(|id| id.read_only || id.browser);
    if let Some(id) = restricted {
        let path = req
            .extensions()
            .get::<axum::extract::MatchedPath>()
            .map(|p| p.as_str());
        let allowed = if id.browser {
            req.method() == Method::GET && path == Some("/v1/magpie/browser/extension")
        } else {
            matches!(*req.method(), Method::GET | Method::HEAD)
                && matches!(
                    path,
                    Some(
                        "/" | "/v1"
                            | "/v1/"
                            | "/me"
                            | "/v1/magpie/me"
                            | "/v1/magpie/quotas"
                            | "/v1/magpie/accounts"
                            | "/v1/magpie/quotas/history"
                            | "/v1/magpie/quotas/cards"
                            | "/v1/magpie/usage"
                            | "/v1/magpie/usage/requests"
                            | "/v1/magpie/limit"
                            | "/v1/magpie/concurrency"
                    )
                )
        };
        if !allowed {
            return (
                StatusCode::FORBIDDEN,
                axum::Json(serde_json::json!({"error": {
                    "code": "gateway_key_read_only", "type": "permission_error",
                    "message": "this gateway key is read-only"
                }})),
            )
                .into_response();
        }
    }
    let pins = req.headers().get_all(crate::codex::upstream::PIN);
    let mut pins = pins.iter();
    if let Some(first) = pins.next()
        && uses_selector(&req)
    {
        let value = std::str::from_utf8(first.as_bytes());
        if pins.next().is_some() || value.is_err() {
            return crate::failure(
                StatusCode::BAD_REQUEST,
                "Invalid X-Magpie-Account",
                crate::access::protocol(req.uri().path()),
            );
        }
        // Codex also checks for header presence before local planning.
        if value.is_ok_and(|s| s.trim().is_empty()) {
            req.headers_mut().remove(crate::codex::upstream::PIN);
        }
    }
    next.run(req).await
}

fn uses_selector(req: &Request) -> bool {
    let path = req.uri().path();
    match *req.method() {
        Method::POST => {
            matches!(
                path,
                crate::CHAT
                    | crate::SHORT_CHAT
                    | crate::RESPONSES
                    | crate::SHORT_RESPONSES
                    | crate::MESSAGES
                    | crate::SHORT_MESSAGES
                    | crate::COUNT
                    | crate::INTERACTIONS
                    | "/api/chat"
                    | "/api/generate"
                    | "/backend-api/codex/responses"
                    | "/backend-api/codex/responses/compact"
                    | "/backend-api/codex/alpha/search"
            ) || path.starts_with("/v1beta/models/")
        }
        Method::GET => {
            req.headers().contains_key("upgrade")
                && matches!(
                    path,
                    crate::RESPONSES | crate::SHORT_RESPONSES | "/backend-api/codex/responses"
                )
        }
        _ => false,
    }
}

async fn enter(
    State(current): State<tokio::sync::watch::Receiver<Guard>>,
    mut req: Request,
    next: Next,
) -> Response {
    let guard = current.borrow().clone();
    let upgrade = (req.method() == Method::GET && req.headers().contains_key("upgrade"))
        .then(|| (req.uri().clone(), req.headers().clone()));
    let cors = match guard.authorize(&mut req).await {
        Ok(cors) => cors,
        Err(error) => return error.reply(crate::access::protocol(req.uri().path())),
    };
    let mut reply = if cors.preflight {
        StatusCode::NO_CONTENT.into_response()
    } else if cors.needs_key {
        Error::Unauthorized.reply(crate::access::protocol(req.uri().path()))
    } else {
        if let Some((uri, headers)) = upgrade
            && matches!(
                req.uri().path(),
                crate::RESPONSES | crate::SHORT_RESPONSES | "/backend-api/codex/responses"
            )
        {
            let ext = req.extensions_mut();
            let replay = Replay {
                current,
                uri,
                headers,
                peer: *ext.get::<ConnectInfo<SocketAddr>>().expect("checked peer"),
                destination: ext.get().copied(),
                original: ext.get::<Caller>().expect("checked caller").clone(),
            };
            ext.insert(replay);
        }
        next.run(req).await
    };
    for (key, value) in &cors.headers {
        reply.headers_mut().append(key, value.clone());
    }
    reply
}

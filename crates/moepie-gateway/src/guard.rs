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
    Json, Router,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
pub use caller::Caller;
use moepie_core::{
    access::{Denied, Identity, KeyStore},
    clock::{Clock, Timestamp},
    gateway_settings::GatewaySettings,
};
use origin::{Check, Origin};
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
use throttle::Throttle;
use tokio::time::Instant;

pub struct Policy {
    pub shared: bool,
    pub trust_proxy: bool,
    pub windows: bool,
    pub allow: Allow,
    pub own: Vec<IpAddr>,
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
        let local = peer.is_loopback() && !page && (!proxy || self.trust_proxy);
        // A tunnel peer on loopback cannot prove that its origin is listed.
        if !self.allow.permits(peer, &self.own) || !local && self.allow.indirect_loopback(peer) {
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
        let (status, kind, message) = match self {
            Self::Forbidden => (
                StatusCode::FORBIDDEN,
                "permission_error",
                "gateway access denied",
            ),
            Self::BadRequest => (
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "send the gateway key in a header",
            ),
            Self::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                "authentication_error",
                "send an enabled gateway key",
            ),
            Self::Throttled(_) => (
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limit_error",
                "too many failed authentications",
            ),
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "server_error",
                "gateway key check unavailable",
            ),
        };
        let body = Json(serde_json::json!({
            "error": {"type": kind, "message": message, "code": null, "param": null}
        }));
        let mut reply = (status, body).into_response();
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

/// A local program can send an arbitrary placeholder. Known refused keys,
/// reserved spellings and unreadable records cannot fall back to that rule.
fn identify(store: &KeyStore, keys: &[String], now: Timestamp) -> Result<Option<Identity>, Error> {
    let mut refused = false;
    for key in keys {
        match store.check(key, now) {
            Ok(who) => return Ok(Some(who)),
            Err(Denied::Unreadable) => return Err(Error::Unavailable),
            Err(Denied::Refused(_)) => refused = true,
            Err(Denied::Unknown) => refused |= store.named(key).map_err(|_| Error::Unavailable)?,
        }
    }
    if refused {
        Err(Error::Unauthorized)
    } else {
        Ok(None)
    }
}

fn public_page(req: &Request) -> bool {
    req.uri().path() == "/me" && matches!(*req.method(), Method::GET | Method::HEAD)
}

impl Guard {
    /// A fallback service puts prefix removal before axum's path matching.
    pub fn wrap(self, routes: Router) -> Router {
        Router::new()
            .fallback_service(routes)
            .layer(middleware::from_fn_with_state(self, enter))
    }
    fn failed(&self) -> Error {
        self.throttle
            .failed(Instant::now())
            .map_or(Error::Unauthorized, Error::Throttled)
    }
    async fn check(&self, keys: Vec<String>) -> Result<Option<Identity>, Error> {
        if keys.is_empty() {
            return Ok(None);
        }
        let store = self.keys.clone();
        let clock = self.clock.clone();
        tokio::task::spawn_blocking(move || identify(&store, &keys, clock.now()))
            .await
            .map_err(|_| Error::Unavailable)?
    }
    pub(crate) async fn authorize(&self, req: &mut Request) -> Result<origin::Cors, Error> {
        let policy = &self.policy;
        let mut source = policy.source(req)?;
        let page = Check::inspect(req.uri(), req.headers(), policy)?;
        let path_agent = policy.agents.take_path(req.uri_mut())?;
        let keys = caller::credentials(req)?;
        let wsl = source
            .wsl
            .and_then(|dest| policy.wsl.as_ref()?.agent(source.peer, dest, &keys));
        source.local |= wsl.is_some();
        if !source.local && !policy.shared {
            return Err(Error::Forbidden);
        }
        let placeholder = wsl
            .or_else(|| keys.first()?.strip_prefix("magpie-"))
            .map(str::to_owned);
        let result = self.check(keys).await;
        let keyed = matches!(result, Ok(Some(_)));
        if source.local && page.rebound && !keyed {
            return Err(Error::Forbidden);
        }
        if !source.local && !keyed && !public_page(req) {
            return Err(self.failed());
        }
        let who = result?;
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
        caller::scrub(req);
        req.extensions_mut().insert(caller);
        Ok(cors)
    }
}
async fn enter(
    State(guard): State<Guard>,
    mut req: Request,
    next: Next,
) -> Result<Response, Error> {
    let cors = guard.authorize(&mut req).await?;
    let mut reply = if cors.preflight {
        StatusCode::NO_CONTENT.into_response()
    } else if cors.needs_key {
        Error::Unauthorized.into_response()
    } else {
        next.run(req).await
    };
    for (key, value) in &cors.headers {
        reply.headers_mut().append(key, value.clone());
    }
    Ok(reply)
}

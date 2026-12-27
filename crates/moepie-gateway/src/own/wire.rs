//! The guard has authenticated the request. Keep the frame, identity and time
//! together until the response is built, including work on the blocking pool.
pub(crate) mod catalog;
mod conversation;
mod diagnostics;
mod exchange;
mod storage;
use super::{Call, info, keys, me, models, oidc, quotas, unavailable};
use crate::{
    Gateway,
    body::Reader,
    guard::{Caller, Guard, throttle::Throttle},
    live::Frame,
    ollama,
};
use axum::{
    Router,
    body::Bytes,
    extract::{Path, Request, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use moepie_core::{access::KeyStore, clock::Timestamp};
use std::{sync::Arc, time::Duration};
use tokio::time::{Instant, timeout};

struct Host {
    gateway: Gateway,
    reader: Reader,
    keys: KeyStore,
    throttle: Arc<Throttle>,
    replay: oidc::Replay,
    guard: tokio::sync::watch::Receiver<Guard>,
    issuers: moepie_core::access::oidc::Issuers,
    cooldown: quotas::Cooldown,
}
struct Input {
    host: Arc<Host>,
    caller: Caller,
    parts: axum::http::request::Parts,
    now: Timestamp,
    bytes: Bytes,
}
pub(crate) fn routes(
    gateway: Gateway,
    reader: Reader,
    guard: tokio::sync::watch::Receiver<Guard>,
) -> Router {
    let initial = guard.borrow().clone();
    let host = Arc::new(Host {
        gateway,
        reader,
        keys: initial.keys,
        throttle: initial.throttle,
        guard,
        issuers: Default::default(),
        replay: Default::default(),
        cooldown: Default::default(),
    });
    Router::new()
        .route("/me", get(|| async { me::page() }))
        .route("/v1/magpie/me", get(handle))
        .route("/v1/magpie/limit", get(handle))
        .route("/v1/magpie/usage", get(handle))
        .route("/v1/magpie/usage/requests", get(handle).post(handle))
        .route("/v1/magpie/accounts", get(handle))
        .route("/v1/magpie/quotas", get(handle))
        .route("/v1/magpie/quotas/history", get(handle))
        .route("/v1/magpie/quotas/cards", get(handle))
        .route("/v1/magpie/quotas/refresh", post(handle))
        .route("/v1/magpie/keys", get(handle).post(handle))
        .route("/v1/magpie/keys/{id}", delete(revoke))
        .route("/v1/magpie/keys/oidc", post(handle))
        .route("/v1/magpie/route", get(handle))
        .route("/v1/magpie/trace", get(handle))
        .route("/v1/magpie/concurrency", get(handle))
        .route("/api/version", get(handle))
        .route("/api/tags", get(handle))
        .route("/api/show", post(handle))
        .route("/api/chat", post(handle))
        .route("/api/generate", post(handle))
        .with_state(host)
}
async fn revoke(state: State<Arc<Host>>, Path(id): Path<String>, mut req: Request) -> Response {
    req.extensions_mut().insert(Revoke(id));
    handle(state, req).await
}
#[derive(Clone)]
struct Revoke(String);
fn preflight(call: Call<'_>) -> Option<Response> {
    match call.request.uri().path() {
        "/v1/magpie/keys" if !keys::issuer(call) => Some(super::forbidden()),
        "/v1/magpie/usage/requests" => super::usage::ingest_check(call),
        p if p.starts_with("/api/") && !call.allowed() => Some(super::forbidden()),
        _ => None,
    }
}
fn read_error(path: &str, error: crate::body::Error) -> Response {
    let (status, message) = error.detail();
    let mut response = if path.starts_with("/api/") {
        ollama::error(status, message)
    } else {
        crate::error(status, message)
    };
    response
        .headers_mut()
        .insert("connection", axum::http::HeaderValue::from_static("close"));
    response
}
async fn handle(State(host): State<Arc<Host>>, req: Request) -> Response {
    let (mut parts, body) = req.into_parts();
    let Some(caller) = parts.extensions.remove::<Caller>() else {
        return super::forbidden();
    };
    let now = host.gateway.services().clock.now();
    // OIDC must validate the bearer and claim its token ID before reading.
    if parts.method == Method::POST && parts.uri.path() == "/v1/magpie/keys/oidc" {
        return host
            .exchange(caller, Request::from_parts(parts, body), now)
            .await;
    }
    let head = axum::http::Request::from_parts(parts, &[][..]);
    if head.method() == Method::POST
        && let Some(response) = preflight(Call::authenticated(&head, &caller))
    {
        return response;
    }
    let (mut parts, _) = head.into_parts();
    let path = parts.uri.path();
    let bytes = if parts.method != Method::POST || path == "/v1/magpie/quotas/refresh" {
        Bytes::new()
    } else {
        let limit = match path {
            "/v1/magpie/keys" => 1 << 20,
            "/v1/magpie/usage/requests" => moepie_core::usage::MAX_REPORT_BYTES,
            _ => crate::body::LIMIT,
        };
        match host
            .reader
            .clone()
            .bounded(limit)
            .read(&mut parts.headers, body)
            .await
        {
            Ok(b) => b,
            Err(e) => return read_error(path, e),
        }
    };
    Input {
        host,
        caller,
        parts,
        now,
        bytes,
    }
    .dispatch()
    .await
}
async fn blocking(f: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|_| unavailable())
}
impl Input {
    async fn dispatch(self) -> Response {
        match self.parts.uri.path() {
            "/v1/magpie/route" | "/v1/magpie/trace" | "/v1/magpie/concurrency" => {
                self.diagnostics().await
            }
            p if p.starts_with("/v1/magpie/quotas") => {
                let secs = if self.parts.method == Method::POST {
                    30
                } else {
                    12
                };
                // This only stops waiting for a synchronous worker. T2-5 must
                // propagate cancellation into the real quota source itself.
                timeout(Duration::from_secs(secs), blocking(move || self.sync()))
                    .await
                    .unwrap_or_else(|_| unavailable())
            }
            "/v1/magpie/accounts" => self.accounts().await,
            "/api/chat" | "/api/generate" => self.conversation().await,
            _ => blocking(move || self.sync()).await,
        }
    }
    async fn accounts(self) -> Response {
        let request = axum::http::Request::from_parts(self.parts, &[][..]);
        let call = Call::authenticated(&request, &self.caller);
        if let Err(reply) = quotas::authorize(call) {
            return *reply;
        }
        let frame = self.host.gateway.pin();
        let accounts = self.host.gateway.services().accounts.as_deref();
        let readings = frame.account_readings(accounts, self.now).await;
        blocking(move || {
            let call = Call::authenticated(&request, &self.caller);
            super::accounts::list(call, &frame.generation, readings.as_ref(), self.now)
        })
        .await
    }
    fn sync(self) -> Response {
        let Self {
            host,
            caller,
            parts,
            now,
            bytes,
        } = self;
        let request = axum::http::Request::from_parts(parts, bytes.as_ref());
        let call = Call::authenticated(&request, &caller);
        let path = request.uri().path();
        if path == "/api/version" {
            return ollama::version(call);
        }
        let frame = host.gateway.pin();
        if path.starts_with("/v1/magpie/keys") {
            return host.key(call, &frame, now);
        }
        catalog::with_inventory(&frame, now, |inv| match path {
            "/api/tags" => ollama::tags(call, inv),
            "/api/show" => ollama::show(call, inv),
            "/v1/magpie/quotas/refresh" => {
                quotas::refresh(call, inv, &Empty(&frame), Instant::now(), &host.cooldown)
            }
            p if p.starts_with("/v1/magpie/quotas") => quotas::get(call, inv, &Empty(&frame), now),
            _ => host.ledger(call, &frame, inv, now),
        })
    }
}
// T2-5 will replace the in-memory empty source. No polling or background task.
struct Empty<'a>(&'a Frame);
impl quotas::Source for Empty<'_> {
    fn read(&self, _: quotas::Read<'_>) -> Vec<serde_json::Value> {
        vec![]
    }
    fn remote(&self, id: &str) -> bool {
        self.0
            .generation
            .providers
            .get(id)
            .is_some_and(|p| p.is_remote())
    }
    fn refresh(&self, _: &str, _: &str) {}
}

//! The guard has authenticated the request. Keep the frame, identity and time
//! together until the response is built, including work on the blocking pool.
pub(crate) mod catalog;
mod diagnostics;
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
    cooldown: quotas::Cooldown,
}
struct Input {
    host: Arc<Host>,
    frame: Arc<Frame>,
    caller: Caller,
    parts: axum::http::request::Parts,
    now: Timestamp,
    bytes: Bytes,
}
pub(crate) fn routes(gateway: Gateway, reader: Reader, guard: &Guard) -> Router {
    let host = Arc::new(Host {
        gateway,
        reader,
        keys: guard.keys.clone(),
        throttle: guard.throttle.clone(),
        replay: Default::default(),
        cooldown: Default::default(),
    });
    Router::new()
        .route("/me", get(|| async { me::page() }))
        .route("/v1/magpie/me", get(handle))
        .route("/v1/magpie/limit", get(handle))
        .route("/v1/magpie/usage", get(handle))
        .route("/v1/magpie/usage/requests", get(handle).post(handle))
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
async fn handle(State(host): State<Arc<Host>>, req: Request) -> Response {
    let (mut parts, body) = req.into_parts();
    let Some(caller) = parts.extensions.remove::<Caller>() else {
        return super::forbidden();
    };
    let frame = host.gateway.pin();
    let now = host.gateway.services().clock.now();
    let path = parts.uri.path();
    let bytes = if parts.method == Method::POST {
        let limit = match path {
            "/v1/magpie/keys" | "/v1/magpie/keys/oidc" => 1 << 20,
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
            Err(e) => return e.into_response(),
        }
    } else {
        Bytes::new()
    };
    Input {
        host,
        frame,
        caller,
        parts,
        now,
        bytes,
    }
    .dispatch()
    .await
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
                timeout(Duration::from_secs(secs), async { self.sync() })
                    .await
                    .unwrap_or_else(|_| unavailable())
            }
            p if p.starts_with("/api/") => self.sync(),
            _ => tokio::task::spawn_blocking(move || self.sync())
                .await
                .unwrap_or_else(|_| unavailable()),
        }
    }
    fn sync(self) -> Response {
        let Self {
            host,
            frame,
            caller,
            parts,
            now,
            bytes,
        } = self;
        let request = axum::http::Request::from_parts(parts, bytes.as_ref());
        let call = Call::authenticated(&request, &caller);
        let path = request.uri().path();
        if path.starts_with("/v1/magpie/keys") {
            return host.key(call, &frame, now);
        }
        catalog::with_inventory(&frame, now, |inv| match path {
            "/api/version" => ollama::version(call),
            "/api/tags" => ollama::tags(call, inv),
            "/api/show" => ollama::show(call, inv),
            "/api/chat" | "/api/generate" => {
                let mode = if path == "/api/chat" {
                    ollama::Mode::Chat
                } else {
                    ollama::Mode::Generate
                };
                match ollama::prepare(call, inv, mode, now) {
                    Err(r) => *r,
                    Ok(_) => info::unknown(),
                }
            }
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

//! Giving the listening socket to the next moepie, and the request that asks
//! for a restart. The transfer between processes belongs to the updater
//! (T5-4), and the callbacks of running Claude tools to its bridge (T2-4).
use crate::listen;
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{
        HeaderMap, StatusCode,
        header::{HOST, ORIGIN, USER_AGENT},
        request::Parts,
        uri::Authority,
    },
    response::{IntoResponse, Response},
    routing::post,
};
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, SocketAddr, TcpListener},
    sync::{Arc, RwLock},
};

/// The socket of the moepie before this one, which goes on accepting until
/// `ack` tells it that this one serves.
pub struct Inherited {
    pub listener: TcpListener,
    /// Dropped uncalled when the socket is not used. May block.
    pub ack: Box<dyn FnOnce() + Send>,
}
impl Inherited {
    /// Only for the address asked for. The settings may have changed since.
    pub(crate) fn matching(self, wanted: &[SocketAddr]) -> Option<Self> {
        let at = self.listener.local_addr().ok()?;
        if listen::same(at, wanted) && self.listener.set_nonblocking(true).is_ok() {
            return Some(self);
        }
        moepie_core::termsafe::diagnostic(format_args!(
            "gateway: the socket handed over listens on {at}, listening anew"
        ));
        None
    }
}

pub const RESTART: &str = "/v1/magpie/restart";

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Restarting {
    /// At once.
    Restarting,
    /// Once what a restart would cut short is done.
    Waiting,
    /// This moepie is not the one that was updated.
    Current,
    /// It has to be restarted the way it was started.
    Unsupported,
}
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub struct Busy {
    pub requests: usize,
    pub tools: usize,
}
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub struct Answer {
    pub state: Restarting,
    /// The next version takes the gateway over while this one finishes.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub handover: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub busy: Option<Busy>,
}

type Restarter = Arc<dyn Fn(&str) -> Answer + Send + Sync>;

/// The updater registers what restarts this moepie into the version it is
/// given. It may block, but returns before the restart ends any request.
#[derive(Clone, Default)]
pub struct Restart(Arc<RwLock<Option<Restarter>>>);
impl Restart {
    pub fn register(&self, restarter: impl Fn(&str) -> Answer + Send + Sync + 'static) {
        *self.0.write().unwrap() = Some(Arc::new(restarter));
    }
    pub fn clear(&self) {
        *self.0.write().unwrap() = None;
    }
    /// `local` reads the guard's verdict on the caller. Mount the route inside
    /// the guard. A request without a verdict is refused.
    pub fn routes(self, local: fn(&Parts) -> bool) -> Router {
        Router::new()
            .route(RESTART, post(restart))
            .with_state((self, local))
    }
}

type Mounted = (Restart, fn(&Parts) -> bool);
async fn restart(State((restart, local)): State<Mounted>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    if let Some(why) = refused(&parts, local) {
        let error = serde_json::json!({
            "type": "permission_error", "message": why, "code": null, "param": null
        });
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "error": error })),
        )
            .into_response();
    }
    let version = version(body).await;
    let restarter = restart.0.read().unwrap().clone();
    let answer = match restarter {
        Some(ask) => tokio::task::spawn_blocking(move || ask(&version)).await,
        None => Ok(Answer {
            state: Restarting::Unsupported,
            handover: false,
            busy: None,
        }),
    };
    let Ok(answer) = answer else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    #[derive(Serialize)]
    struct Reply {
        version: &'static str,
        #[serde(flatten)]
        answer: Answer,
    }
    Json(Reply {
        version: env!("CARGO_PKG_VERSION"),
        answer,
    })
    .into_response()
}

/// Only a program on this computer that calls localhost or a loopback address.
/// Never another machine, a web page or a call to another name.
fn refused(parts: &Parts, local: fn(&Parts) -> bool) -> Option<&'static str> {
    if !local(parts) {
        return Some("only a program on this computer can restart moepie, over loopback");
    }
    if from_browser(&parts.headers) {
        return Some("a web page cannot restart moepie, run the update in a terminal");
    }
    if !loopback_host(parts) {
        return Some("moepie restarts only on a call to localhost or a loopback address");
    }
    None
}

/// What a browser puts on every request and a page's script can't take off.
fn from_browser(headers: &HeaderMap) -> bool {
    headers.contains_key(ORIGIN)
        || headers
            .keys()
            .any(|name| name.as_str().starts_with("sec-fetch-"))
        || headers
            .get_all(USER_AGENT)
            .iter()
            .any(|agent| agent.as_bytes().starts_with(b"Mozilla/"))
}

fn loopback_host(parts: &Parts) -> bool {
    let mut hosts = parts.headers.get_all(HOST).iter();
    let header = hosts
        .next()
        .and_then(|h| h.to_str().ok()?.parse::<Authority>().ok());
    let (Some(header), None) = (header, hosts.next()) else {
        return false;
    };
    [Some(&header), parts.uri.authority()]
        .into_iter()
        .flatten()
        .all(|authority| {
            if authority.as_str().contains('@') {
                return false;
            }
            let host = authority.host().trim_matches(['[', ']']);
            host.eq_ignore_ascii_case("localhost")
                || host
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.to_canonical().is_loopback())
        })
}

/// The version put in, for the restarter to compare. Anything unreadable is
/// an empty one, as on 0.1.17.
async fn version(body: Body) -> String {
    #[derive(Default, Deserialize)]
    struct Asked {
        #[serde(default)]
        version: String,
    }
    let Ok(bytes) = to_bytes(body, 4096).await else {
        return String::new();
    };
    let mut values = serde_json::Deserializer::from_slice(&bytes).into_iter::<Asked>();
    let asked = values.next().and_then(Result::ok).unwrap_or_default();
    asked.version
}

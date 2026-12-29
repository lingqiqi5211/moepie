//! Model routes for agents. The management API and local agent wiring live
//! outside this router.

mod access;
#[doc(hidden)]
pub mod affinity;
#[doc(hidden)]
pub mod body;
mod chat;
#[doc(hidden)]
pub mod classify;
#[doc(hidden)]
pub mod claude_bridge;
mod client_shapes;
#[doc(hidden)]
pub mod code_assist;
#[doc(hidden)]
pub mod codex;
mod completion;
pub mod copilot;
mod deliver;
mod run;
#[doc(hidden)]
pub mod vertex;
pub use state::{Gateway, Services};
mod plugins;
mod prepare;
mod send;
mod state;

mod diagnostics;
mod discovery;
mod gemini;
#[doc(hidden)]
pub mod guard;
mod history;
#[doc(hidden)]
pub mod hold;
mod interactions;
mod lineage;
#[doc(hidden)]
pub mod live;
mod messages;
#[doc(hidden)]
pub mod ollama;
#[doc(hidden)]
pub mod own;
#[doc(hidden)]
pub mod plan;
mod recall;
#[doc(hidden)]
pub mod retry;
#[doc(hidden)]
pub mod session;
mod socket;
#[cfg(test)]
#[path = "../../../tests/unit-rust/src/vendor_fixture.rs"]
mod tests;
#[doc(hidden)]
pub mod tool_loop;
#[doc(hidden)]
pub mod trace;
mod translate;
mod vendor;
#[doc(hidden)]
pub mod waiting;
mod zen_free;
pub use socket::Sockets;

use std::time::Duration;

use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    http::StatusCode,
    middleware,
    response::{IntoResponse, Response},
    routing::{MethodRouter, get, post},
};
use moepie_core::providers::GatewayConfig;
use moepie_protocol::Protocol;
use reqwest::{Client, redirect};
use serde::Serialize;
use utoipa::{OpenApi, ToSchema};

const INTERACTIONS: &str = "/v1beta/interactions";
const CHAT: &str = "/v1/chat/completions";
const RESPONSES: &str = "/v1/responses";
const MESSAGES: &str = "/v1/messages";
const SHORT_MESSAGES: &str = "/messages";
const COUNT: &str = "/v1/messages/count_tokens";
const SHORT_RESPONSES: &str = "/responses";
const INFO_ALIASES: [&str; 2] = ["/v1", "/v1/"];
const SHORT_MODELS: &str = "/models";
const SHORT_CHAT: &str = "/chat/completions";

/// Serve with `into_make_service_with_connect_info::<SocketAddr>()` so the
/// access layer can verify the peer independently of any client-supplied header.
pub fn router(catalog: GatewayConfig) -> Result<Router, reqwest::Error> {
    with_sockets(catalog, Sockets::default())
}

pub fn with_sockets(catalog: GatewayConfig, sockets: Sockets) -> Result<Router, reqwest::Error> {
    let client = Client::builder()
        .redirect(redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .build()?;
    Ok(routes(Gateway::new(catalog, sockets, client)))
}
pub fn routes(state: Gateway) -> Router {
    let guard = guard::Guard {
        policy: std::sync::Arc::new(guard::Policy::new(None, "")),
        keys: moepie_core::access::KeyStore::unconfigured(),
        throttle: Default::default(),
        clock: state.services().clock.clone(),
    };
    guarded_routes(
        state,
        body::Reader::catalog(body::room::Room::for_memory(0)),
        Router::new(),
        tokio::sync::watch::channel(guard).1,
    )
}

/// Additional services and both kinds of fallback use the same access policy.
#[doc(hidden)]
pub fn guarded_routes(
    mut state: Gateway,
    reader: body::Reader,
    additional: Router,
    guard: tokio::sync::watch::Receiver<guard::Guard>,
) -> Router {
    state.reader = Some(reader.clone());
    let management = own::wire::routes(state.clone(), reader.clone(), guard.clone());
    let mut models = models(reader.clone());
    if let Some(root) = state
        .services()
        .root
        .as_deref()
        .and_then(std::path::Path::parent)
    {
        let samples = std::sync::Arc::new(client_shapes::Samples::new(root.to_owned()));
        models = models.layer(middleware::from_fn_with_state(
            samples,
            client_shapes::capture,
        ));
    }
    let app = models
        .route(
            "/backend-api/codex/{*rest}",
            axum::routing::any(codex::backend::handler),
        )
        .layer(axum::Extension(reader))
        .fallback(missing)
        .layer(DefaultBodyLimit::max(body::LIMIT))
        .with_state(state)
        .merge(management)
        .merge(additional)
        .method_not_allowed_fallback(missing);
    guard::Guard::follow(app, guard)
}

// The real-socket test enumerates this same registration list.
macro_rules! model_routes {
    ($json:ident, $($path:expr => $method:expr),+ $(,)?) => {
        #[doc(hidden)]
        pub const MODEL_PATHS: &[&str] = &[$($path),+];
        fn models(reader: body::Reader) -> Router<Gateway> {
            let $json = |route: MethodRouter<Gateway>| {
                route.route_layer(middleware::from_fn_with_state(reader.clone(), access::intake))
            };
            Router::new()$(.route($path, $method))+
        }
    };
}
model_routes!(json,
    "/" => get(discovery::info),
    INFO_ALIASES[0] => get(discovery::info),
    INFO_ALIASES[1] => get(discovery::info),
    "/api/hello" => get(discovery::hello),
    "/v1/models" => get(discovery::models),
    "/v1/codex/models" => get(codex::catalog::get),
    SHORT_MODELS => get(discovery::models),
    "/v1/models/{*id}" => get(discovery::model),
    "/v1beta/models" => get(discovery::models),
    INTERACTIONS => json(post(interactions::create)),
    "/v1beta/models/{*call}" => json(post(gemini::call)),
    CHAT => json(post(chat::forward)),
    SHORT_CHAT => json(post(chat::forward)),
    RESPONSES => json(post(chat::responses)).get(socket::upgrade),
    SHORT_RESPONSES => json(post(chat::responses)).get(socket::upgrade),
    MESSAGES => json(post(messages::forward)),
    SHORT_MESSAGES => json(post(messages::forward)),
    COUNT => json(post(messages::token_count)),
);

async fn missing() -> Response {
    own::info::unknown()
}

#[derive(Serialize, ToSchema)]
struct GatewayError {
    error: ErrorDetail,
}

#[derive(Debug, Serialize, ToSchema)]
struct ErrorDetail {
    code: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    message: String,
    param: Option<String>,
}

fn error_kind(status: StatusCode) -> &'static str {
    match status {
        StatusCode::PAYLOAD_TOO_LARGE => "request_too_large",
        StatusCode::BAD_REQUEST | StatusCode::UNSUPPORTED_MEDIA_TYPE => "invalid_request_error",
        StatusCode::UNAUTHORIZED => "authentication_error",
        StatusCode::FORBIDDEN => "permission_error",
        StatusCode::NOT_FOUND => "not_found_error",
        StatusCode::TOO_MANY_REQUESTS => "rate_limit_error",
        _ => "api_error",
    }
}

fn error(status: StatusCode, message: &'static str) -> Response {
    failure(status, message, Protocol::Chat)
}

fn failure(status: StatusCode, message: &str, client: Protocol) -> Response {
    rejection(
        status,
        ErrorDetail {
            code: None,
            kind: error_kind(status).into(),
            message: message.into(),
            param: None,
        },
        client,
    )
}

fn rejection(status: StatusCode, error: ErrorDetail, client: Protocol) -> Response {
    if client == Protocol::Gemini {
        return gemini::error(status, error.message);
    }
    if client == Protocol::Messages {
        (
            status,
            Json(messages::MessagesError {
                kind: "error",
                error: messages::MessageDetail {
                    error,
                    details: None,
                },
            }),
        )
            .into_response()
    } else {
        (status, Json(GatewayError { error })).into_response()
    }
}

/// Export only operations that are mounted on the model listener. Give each
/// short path its own operation id so generated clients can call both forms.
pub fn openapi() -> utoipa::openapi::OpenApi {
    #[derive(OpenApi)]
    #[openapi(paths(
        discovery::info,
        discovery::hello,
        discovery::models,
        discovery::model,
        chat::forward,
        chat::responses,
        socket::upgrade,
        messages::forward,
        messages::token_count,
        gemini::models,
        gemini::call,
        gemini::stream,
        gemini::count,
        interactions::create
    ))]
    struct Mounted;
    let mut api = Mounted::openapi();
    for (path, source, name) in [
        (INFO_ALIASES[0], "/", "infoV1"),
        (INFO_ALIASES[1], "/", "infoV1Slash"),
        (SHORT_MODELS, "/v1/models", "modelsShort"),
        (SHORT_CHAT, CHAT, "chatShort"),
        (SHORT_MESSAGES, MESSAGES, "messagesShort"),
        (SHORT_RESPONSES, RESPONSES, "responsesShort"),
    ] {
        let mut item = api.paths.paths[source].clone();
        if source == RESPONSES {
            item.get.as_mut().expect("socket upgrade").operation_id =
                Some("responsesSocketShort".into());
        }
        let operation = item
            .post
            .as_mut()
            .or(item.get.as_mut())
            .expect("GET or POST alias");
        operation.operation_id = Some(name.into());
        api.paths.paths.insert(path.into(), item);
    }
    api
}

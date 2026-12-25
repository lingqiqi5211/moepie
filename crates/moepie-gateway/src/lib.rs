//! Model routes for agents. The management API and local agent wiring live
//! outside this router.

mod access;
#[doc(hidden)]
pub mod affinity;
mod chat;
mod diagnostics;
mod discovery;
mod gemini;
mod history;
#[doc(hidden)]
pub mod hold;
mod interactions;
mod lineage;
#[doc(hidden)]
pub mod live;
mod messages;
#[doc(hidden)]
pub mod plan;
#[doc(hidden)]
pub mod session;
mod socket;
#[cfg(test)]
#[path = "../../../tests/unit-rust/src/vendor_fixture.rs"]
mod tests;
mod translate;
mod vendor;
pub use socket::Sockets;

use std::{sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    http::StatusCode,
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use moepie_core::providers::Catalog;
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

#[derive(Clone)]
struct Gateway {
    catalog: Arc<Catalog>,
    client: Client,
    post: fn(&Client, reqwest::Url) -> reqwest::RequestBuilder,
    learned: vendor::Learned,
    history: history::History,
    sockets: Sockets,
}

/// Serve with `into_make_service_with_connect_info::<SocketAddr>()` so the
/// access layer can verify the peer independently of any client-supplied header.
pub fn router(catalog: Catalog) -> Result<Router, reqwest::Error> {
    with_sockets(catalog, Sockets::default())
}

pub fn with_sockets(catalog: Catalog, sockets: Sockets) -> Result<Router, reqwest::Error> {
    let client = Client::builder()
        .redirect(redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .build()?;
    Ok(routes(Gateway::new(catalog, sockets, client)))
}
impl Gateway {
    fn new(catalog: Catalog, sockets: Sockets, client: Client) -> Self {
        Self {
            catalog: Arc::new(catalog),
            client,
            post: Client::post,
            learned: Default::default(),
            history: Default::default(),
            sockets,
        }
    }
}
fn routes(state: Gateway) -> Router {
    Router::new()
        .route("/", get(discovery::info))
        .route(INFO_ALIASES[0], get(discovery::info))
        .route(INFO_ALIASES[1], get(discovery::info))
        .route("/api/hello", get(discovery::hello))
        .route("/v1/models", get(discovery::models))
        .route(SHORT_MODELS, get(discovery::models))
        .route("/v1/models/{*id}", get(discovery::model))
        .route(INTERACTIONS, post(interactions::create))
        .route("/v1beta/models", get(gemini::models))
        .route("/v1beta/models/{*call}", post(gemini::call))
        .route(CHAT, post(chat::forward))
        .route(SHORT_CHAT, post(chat::forward))
        .route(RESPONSES, post(chat::responses).get(socket::upgrade))
        .route(SHORT_RESPONSES, post(chat::responses).get(socket::upgrade))
        .route(MESSAGES, post(messages::forward))
        .route(SHORT_MESSAGES, post(messages::forward))
        .route(COUNT, post(messages::count))
        .method_not_allowed_fallback(missing)
        .fallback(missing)
        .layer(DefaultBodyLimit::max(access::BODY_LIMIT))
        .layer(middleware::from_fn(access::guard))
        .with_state(state)
}

async fn missing() -> Response {
    error(StatusCode::NOT_FOUND, "unknown gateway route")
}

#[derive(Serialize, ToSchema)]
struct GatewayError {
    error: ErrorDetail,
}

#[derive(Serialize, ToSchema)]
struct ErrorDetail {
    code: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    message: String,
    param: Option<String>,
}

fn error_kind(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST
        | StatusCode::PAYLOAD_TOO_LARGE
        | StatusCode::UNSUPPORTED_MEDIA_TYPE => "invalid_request_error",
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

fn failure(status: StatusCode, message: &'static str, client: Protocol) -> Response {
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
        messages::count,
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

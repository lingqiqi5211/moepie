//! Only these fields can leave the gateway in a discovery reply. In particular,
//! a provider's base URL and key are never part of the serialization graph.

use crate::own::wire::catalog::discovery;
use axum::{
    Json,
    extract::{Path, Request},
    response::Response,
};
use serde::Serialize;
use utoipa::ToSchema;

use crate::{Gateway, GatewayError};

#[derive(Serialize, ToSchema)]
pub(super) struct Hello {
    name: &'static str,
    version: &'static str,
}

const IDENTITY: Hello = Hello {
    name: "magpie",
    version: env!("CARGO_PKG_VERSION"),
};

#[derive(Serialize, ToSchema)]
pub(super) struct GatewayInfo {
    #[serde(flatten)]
    identity: Hello,
    apis: Vec<&'static str>,
    models: usize,
    window: bool,
    pid: u32,
    serves: &'static str,
}

#[utoipa::path(get, path = "/api/hello", responses(
    (status = 200, description = "Gateway identity probe", body = Hello),
    (status = 403, description = "Local access required", body = GatewayError)
))]
pub(super) async fn hello() -> Json<Hello> {
    Json(IDENTITY)
}

#[utoipa::path(get, path = "/", responses(
    (status = 200, description = "Gateway identity and available APIs", body = GatewayInfo),
    (status = 403, description = "Local access required", body = GatewayError)
))]
pub(super) async fn info(g: Gateway, req: Request) -> Response {
    discovery(g, req, None).await
}

#[derive(Serialize, ToSchema)]
struct ModelInfo<'a> {
    id: &'a str,
    object: &'static str,
    #[serde(rename = "type")]
    kind: &'static str,
    owned_by: &'a str,
    created: u64,
    created_at: &'static str,
    display_name: &'a str,
    native_endpoints: Vec<&'static str>,
    supported_parameters: &'static [&'static str],
    reasoning: bool,
    reasoning_levels: &'static [&'static str],
    supported_reasoning_levels: &'static [&'static str],
    tool_call: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    magpie_label: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct ModelList<'a> {
    object: &'static str,
    has_more: bool,
    data: Vec<ModelInfo<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_id: Option<&'a str>,
}

#[utoipa::path(get, path = "/v1/models", responses(
    (status = 200, description = "Configured models", body = ModelList),
    (status = 403, description = "Local access required", body = GatewayError)
))]
pub(super) async fn models(g: Gateway, req: Request) -> Response {
    discovery(g, req, None).await
}

#[utoipa::path(get, path = "/v1/models/{id}",
    params(("id" = String, Path, description = "Provider and model, including the slash")),
    responses(
        (status = 200, description = "One configured model", body = ModelInfo),
        (status = 403, description = "Local access required", body = GatewayError),
        (status = 404, description = "Unknown model", body = GatewayError)
    )
)]
pub(super) async fn model(g: Gateway, Path(id): Path<String>, req: Request) -> Response {
    discovery(g, req, Some(id)).await
}

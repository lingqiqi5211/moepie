//! Only these fields can leave the gateway in a discovery reply. In particular,
//! a provider's base URL and key are never part of the serialization graph.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use moepie_core::{catalog::Entry as Model, providers::ProviderSet};
use serde::Serialize;
use utoipa::ToSchema;

use crate::{CHAT, Gateway, GatewayError, MESSAGES, RESPONSES, error};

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
pub(super) async fn info(State(g): State<Gateway>) -> Json<GatewayInfo> {
    Json(GatewayInfo {
        identity: IDENTITY,
        apis: vec![
            CHAT,
            RESPONSES,
            MESSAGES,
            "/v1beta/models/{model}:generateContent",
        ],
        models: g.pin().generation.catalog.models().len(),
        window: false,
        pid: std::process::id(),
        serves: "serve",
    })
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

fn model_object<'a>(model: &'a Model, providers: &ProviderSet) -> ModelInfo<'a> {
    let urls = &providers
        .get(&model.provider)
        .expect("catalog owner")
        .endpoints;
    // 0.1.17 uses these fixed creation dates for clients of the OpenAI and
    // Anthropic catalogs, even when the provider gives no date.
    ModelInfo {
        id: &model.id,
        object: "model",
        kind: "model",
        owned_by: &model.provider,
        created: 0,
        created_at: "2025-01-01T00:00:00Z",
        display_name: &model.upstream,
        native_endpoints: [
            (&urls.chat, CHAT),
            (&urls.responses, RESPONSES),
            (&urls.anthropic, MESSAGES),
        ]
        .into_iter()
        .filter_map(|(url, path)| url.is_some().then_some(path))
        .collect(),
        supported_parameters: &["tools", "tool_choice"],
        reasoning: false,
        reasoning_levels: &[],
        supported_reasoning_levels: &[],
        tool_call: true,
        magpie_label: None,
    }
}

#[utoipa::path(get, path = "/v1/models", responses(
    (status = 200, description = "Configured models", body = ModelList),
    (status = 403, description = "Local access required", body = GatewayError)
))]
pub(super) async fn models(State(g): State<Gateway>) -> Response {
    let frame = g.pin();
    let models = frame.generation.catalog.models();
    let data = models
        .iter()
        .map(|model| {
            let mut obj = model_object(model, &frame.generation.providers);
            obj.magpie_label = Some(format!("{} · {}", model.upstream, model.provider_name));
            obj
        })
        .collect();
    Json(ModelList {
        object: "list",
        has_more: false,
        data,
        first_id: models.first().map(|m| m.id.as_str()),
        last_id: models.last().map(|m| m.id.as_str()),
    })
    .into_response()
}

#[utoipa::path(get, path = "/v1/models/{id}",
    params(("id" = String, Path, description = "Provider and model, including the slash")),
    responses(
        (status = 200, description = "One configured model", body = ModelInfo),
        (status = 403, description = "Local access required", body = GatewayError),
        (status = 404, description = "Unknown model", body = GatewayError)
    )
)]
pub(super) async fn model(State(g): State<Gateway>, Path(id): Path<String>) -> Response {
    let frame = g.pin();
    match frame.generation.catalog.lookup(&id) {
        Some(m) => Json(model_object(m, &frame.generation.providers)).into_response(),
        None => error(StatusCode::NOT_FOUND, "unknown model"),
    }
}

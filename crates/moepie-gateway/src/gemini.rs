//! The method lives after the last colon. A model may contain slashes and
//! tags, and streamGenerateContent uses SSE even without an alt parameter.
use crate::{Gateway, chat};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, State, rejection::BytesRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use moepie_core::providers::{Catalog, Model};
use moepie_protocol::{Protocol::Gemini, gemini, request};
use serde::Serialize;
use std::collections::HashMap;
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
pub(super) struct GoogleError {
    error: GoogleDetail,
}
#[derive(Serialize, ToSchema)]
struct GoogleDetail {
    code: u16,
    message: String,
    status: &'static str,
}

pub(super) fn error(code: StatusCode, message: String) -> Response {
    let status = match code.as_u16() {
        400 | 413 => "INVALID_ARGUMENT",
        401 => "UNAUTHENTICATED",
        403 => "PERMISSION_DENIED",
        404 => "NOT_FOUND",
        408 => "DEADLINE_EXCEEDED",
        429 => "RESOURCE_EXHAUSTED",
        500 => "INTERNAL",
        502 | 503 | 529 => "UNAVAILABLE",
        _ => "UNKNOWN",
    };
    (
        code,
        Json(GoogleError {
            error: GoogleDetail {
                code: code.as_u16(),
                message,
                status,
            },
        }),
    )
        .into_response()
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct GeminiModel {
    name: String,
    display_name: String,
    description: String,
    supported_generation_methods: [&'static str; 3],
}
#[derive(Serialize, ToSchema)]
struct GeminiModels {
    models: Vec<GeminiModel>,
}

fn entry(id: &str, model: &str) -> GeminiModel {
    let display_name = if model.starts_with("gemini-") {
        model
            .split('-')
            .map(|word| {
                let mut chars = word.chars();
                chars
                    .next()
                    .map(|c| format!("{}{}", c.to_ascii_uppercase(), chars.as_str()))
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        model.into()
    };
    GeminiModel {
        name: format!("models/{id}"),
        description: format!("{display_name} via magpie"),
        display_name,
        supported_generation_methods: ["generateContent", "streamGenerateContent", "countTokens"],
    }
}

fn short(model: &Model) -> &str {
    model.upstream.rsplit('/').next().unwrap_or_default()
}

// Expose automatic names only when the same model has multiple providers.
// Resolve them in config order until the routing scheduler lands.
pub(super) fn auto<'a>(catalog: &'a Catalog, asked: &str) -> Option<&'a Model> {
    let id = asked.strip_prefix("auto/")?;
    let mut matches = catalog.models().iter().filter(|m| short(m) == id);
    let first = matches.next()?;
    matches
        .any(|m| m.provider.id != first.provider.id)
        .then_some(first)
}

#[utoipa::path(get,path="/v1beta/models",operation_id="geminiModels",responses(
    (status=200,description="Configured models and their generation methods",body=GeminiModels),
    (status=403,description="Local access required",body=GoogleError)
))]
pub(super) async fn models(State(g): State<Gateway>) -> Response {
    let all = g.catalog.models();
    let mut owners = HashMap::new();
    for m in all {
        let (owner, group) = owners.entry(short(m)).or_insert((&m.provider.id, false));
        *group |= *owner != &m.provider.id;
    }
    let mut models = Vec::new();
    for m in all {
        let id = short(m);
        if let Some((_, true)) = owners.remove(id) {
            models.push(entry(&format!("auto/{id}"), id));
        }
    }
    models.extend(all.iter().map(|m| entry(&m.id, &m.upstream)));
    Json(GeminiModels { models }).into_response()
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TokenEstimate {
    total_tokens: usize,
}

#[utoipa::path(post,path="/v1beta/models/{model}:countTokens",operation_id="geminiCountTokens",
    params(("model"=String,Path,description="Model name including any provider prefix")),
    request_body=Object, responses(
        (status=200,description="Local estimate for contents or generateContentRequest",body=TokenEstimate),
        (status=400,description="Invalid model or input",body=GoogleError),
        (status=403,description="Local access required",body=GoogleError),
        (status=408,description="No request body progress for 60 seconds",body=GoogleError),
        (status=413,description="Request exceeds 512 MiB",body=GoogleError),
        (status=415,description="Unsupported media type",body=GoogleError)
))]
fn count(body: &[u8]) -> Response {
    match request::gemini::estimate(body) {
        Some(total_tokens) => Json(TokenEstimate { total_tokens }).into_response(),
        None => error(
            StatusCode::BAD_REQUEST,
            "invalid token count request".into(),
        ),
    }
}

fn ask<'a>(headers: &'a HeaderMap, body: &'a [u8], model: &'a str, stream: bool) -> chat::Ask<'a> {
    chat::Ask {
        socket_caller: None,
        protocol: Gemini,
        body,
        headers,
        model,
        stream,
        beta: false,
        input: None,
        purpose: chat::Purpose::Generate,
    }
}

#[utoipa::path(post,path="/v1beta/models/{model}:streamGenerateContent",operation_id="streamGenerateContent",
    params(("model"=String,Path,description="Model name including any provider prefix"),("alt"=Option<String>,Query,description="Optional sse")),
    request_body=Object,responses(
        (status=200,description="Incremental candidates and usage",body=String,content_type="text/event-stream"),
        (status=400,description="Invalid model or input",body=GoogleError),
        (status=403,description="Local access required",body=GoogleError),
        (status=404,description="Unknown model",body=GoogleError),
        (status=408,description="No request body progress for 60 seconds",body=GoogleError),
        (status=413,description="Request exceeds 512 MiB",body=GoogleError),
        (status=415,description="Unsupported media type",body=GoogleError),
        (status="default",description="Upstream error",body=GoogleError)
))]
async fn stream(g: Gateway, headers: HeaderMap, body: &[u8], model: &str) -> Response {
    chat::generate(g, ask(&headers, body, model, true), None).await
}

#[utoipa::path(post,path="/v1beta/models/{model}:generateContent",operation_id="generateContent",
    params(("model"=String,Path,description="Model name including any provider prefix")),
    request_body=Object, responses(
        (status=200,description="Completed candidates and usage",body=Object),
        (status=400,description="Invalid model or input",body=GoogleError),
        (status=403,description="Local access required",body=GoogleError),
        (status=404,description="Unknown model",body=GoogleError),
        (status=408,description="No request body progress for 60 seconds",body=GoogleError),
        (status=413,description="Request exceeds 512 MiB",body=GoogleError),
        (status=415,description="Unsupported media type",body=GoogleError),
        (status="default",description="Upstream error",body=GoogleError)
))]
pub(super) async fn call(
    State(g): State<Gateway>,
    Path(path): Path<String>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let Some((model, method)) = path.rsplit_once(':') else {
        return error(
            StatusCode::NOT_FOUND,
            "expected /v1beta/models/{model}:generateContent".into(),
        );
    };
    let body = match body {
        Ok(b) => b,
        Err(e) => return error(e.status(), "cannot read request body".into()),
    };
    let model = model.trim();
    if model.is_empty() || model.starts_with('/') || model.ends_with('/') {
        return error(StatusCode::BAD_REQUEST, "invalid model".into());
    }
    let Some(body) = gemini::native(&body) else {
        return error(StatusCode::BAD_REQUEST, "invalid request".into());
    };
    match method {
        "countTokens" => count(&body),
        "streamGenerateContent" => stream(g, headers, &body, model).await,
        "generateContent" => chat::generate(g, ask(&headers, &body, model, false), None).await,
        _ => error(StatusCode::NOT_FOUND, "unknown method".into()),
    }
}

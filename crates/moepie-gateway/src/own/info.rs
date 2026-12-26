use super::{Call, forbidden};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

/// Pass the APIs advertised by the listener and the size of this caller's inventory.
pub struct Info<'a> {
    pub version: &'a str,
    pub window: bool,
    pub pid: u32,
    pub serves: &'a str,
    pub apis: &'a [&'a str],
    pub models: usize,
}
pub fn get(call: Call<'_>, data: &Info<'_>) -> Response {
    if !call.allowed() {
        return forbidden();
    }
    let mut out = json!({"name":"magpie","version":data.version});
    if call.request.uri().path() != "/api/hello" {
        out["window"] = json!(data.window);
        out["models"] = json!(data.models);
        out["apis"] = json!(data.apis);
        if call.local {
            out["pid"] = json!(data.pid);
            out["serves"] = json!(data.serves);
        }
    }
    Json(out).into_response()
}
pub fn unknown() -> Response {
    crate::error(
        StatusCode::NOT_FOUND,
        "magpie serves /v1/chat/completions, /v1/responses, /v1/messages, /v1/systemone, /v1/images/generations, /v1/images/edits, /v1/videos, /v1/embeddings, /v1/rerank, /v1/audio/transcriptions, /v1/audio/translations, /v1beta/models/* and /v1beta/interactions",
    )
}

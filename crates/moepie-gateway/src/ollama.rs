//! Ollama discovery and the local dialect at the boundary of the existing
//! Chat pipeline. The caller binds transport and keeps the original guard.
mod input;
mod output;
use crate::own::{Call, forbidden, models::Inventory};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use moepie_core::{catalog::Entry, clock::Timestamp};
pub use output::Writer;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const MODIFIED: &str = "2025-01-01T00:00:00Z";
fn details(e: &Entry) -> Value {
    let mut d = json!({"parent_model":"","format":"","family":"magpie","families":["magpie"],"parameter_size":"","quantization_level":""});
    if e.model.context > 0 {
        d["context_length"] = json!(e.model.context)
    }
    d
}
fn capabilities(e: &Entry) -> Vec<&'static str> {
    let mut caps = vec!["completion", "tools"];
    if e.images {
        caps.push("vision")
    }
    if e.model.reasoning || e.model.always_thinks || !e.model.efforts.is_empty() {
        caps.push("thinking")
    }
    caps
}
fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error":message}))).into_response()
}
pub fn version(call: Call<'_>) -> Response {
    if !call.allowed() {
        return forbidden();
    }
    Json(json!({"version":"0.12.6"})).into_response()
}
pub fn tags(call: Call<'_>, inv: &Inventory<'_>) -> Response {
    if !call.allowed() {
        return forbidden();
    }
    let models:Vec<_>=inv.shown(call).into_iter().map(|e|{
        let digest=format!("{:x}",Sha256::digest(e.id.as_bytes()));
        json!({"name":e.id,"model":e.id,"modified_at":MODIFIED,"size":0,"digest":digest,"details":details(e),"capabilities":capabilities(e)})
    }).collect();
    Json(json!({"models":models})).into_response()
}
fn read<T: serde::de::DeserializeOwned>(call: Call<'_>) -> Result<T, Box<Response>> {
    if !call.allowed() {
        return Err(Box::new(forbidden()));
    }
    if call.request.body().len() > crate::access::BODY_LIMIT {
        return Err(Box::new(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request too large",
        )));
    }
    serde_json::from_slice(call.request.body())
        .map_err(|_| Box::new(error(StatusCode::BAD_REQUEST, "invalid request")))
}
fn resolve<'a>(call: Call<'_>, inv: &'a Inventory<'_>, name: &str) -> Option<(&'a Entry, String)> {
    let shown = inv.shown(call);
    let lookup = |s: &str| {
        shown.iter().copied().find(|e| e.id == s).or_else(|| {
            if !inv.preferences.bare_model_ids {
                return None;
            }
            inv.aliases(&shown)
                .into_iter()
                .find(|(id, _)| *id == s)
                .map(|(_, e)| e)
        })
    };
    if let Some(e) = lookup(name) {
        return Some((e, name.into()));
    }
    let bare = name.strip_suffix(":latest")?;
    Some((lookup(bare)?, bare.into()))
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Show {
    #[serde(deserialize_with = "input::nullable")]
    model: String,
    #[serde(deserialize_with = "input::nullable")]
    name: String,
}
pub fn show(call: Call<'_>, inv: &Inventory<'_>) -> Response {
    let req = match read::<Show>(call) {
        Ok(v) => v,
        Err(e) => return *e,
    };
    let id = [req.model.trim(), req.name.trim()]
        .into_iter()
        .find(|s| !s.is_empty());
    let Some(id) = id else {
        return error(StatusCode::BAD_REQUEST, "model is required");
    };
    let Some((e, _)) = resolve(call, inv, id) else {
        return error(StatusCode::NOT_FOUND, "model not found");
    };
    let labels = inv.preferences.labels("", &[e]);
    let context = match e.model.context {
        0 => 32768,
        n => n,
    };
    let info = json!({"general.architecture":"magpie","general.basename":labels[0],"general.parameter_count":0,"magpie.context_length":context,"magpie.embedding_length":0});
    Json(json!({"modelfile":"","parameters":"","template":"","details":details(e),"model_info":info,"capabilities":capabilities(e),"modified_at":MODIFIED})).into_response()
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Chat,
    Generate,
}
pub struct Forward {
    pub body: Vec<u8>,
    pub reply: Writer,
}
/// A local load acknowledgement or a rejection is returned without a send.
/// Forward only the converted JSON through normal Chat admission and routing.
pub fn prepare(
    call: Call<'_>,
    inv: &Inventory<'_>,
    mode: Mode,
    now: Timestamp,
) -> Result<Forward, Box<Response>> {
    let mut req: input::Request = read(call)?;
    let name = req.model.trim();
    if name.is_empty() {
        return Err(Box::new(error(
            StatusCode::BAD_REQUEST,
            "model is required",
        )));
    }
    let resolved = resolve(call, inv, name);
    let empty = req.empty(mode);
    if resolved.is_none() && empty {
        return Err(Box::new(error(StatusCode::NOT_FOUND, "model not found")));
    }
    req.model = resolved.map_or_else(|| name.into(), |(_, id)| id);
    let reply = Writer::new(&req, mode, now);
    if empty {
        return Err(Box::new(reply.loaded(now)));
    }
    let value = req
        .convert(mode)
        .map_err(|msg| Box::new(error(StatusCode::BAD_REQUEST, msg)))?;
    let body = serde_json::to_vec(&value).expect("valid Chat request");
    if body.len() > crate::access::BODY_LIMIT {
        return Err(Box::new(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request too large",
        )));
    }
    Ok(Forward { body, reply })
}

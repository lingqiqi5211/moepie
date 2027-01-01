//! Decode a complete page before recording its cursor or any model.
use super::{Kind, Model, kinds, metadata::Record, transport::FetchError};
use crate::providers::Protocol;
use moepie_protocol::{array as list, string};
use serde_json::{Value, value::to_raw_value};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Standard,
    Remote,
    Gemini,
    Azure,
    Kilo,
    Cline,
    Jev,
    Decisions,
    Public,
}

pub(super) struct Page {
    pub models: Vec<Model>,
    pub next: Option<String>,
}
fn number(v: &Value) -> u32 {
    v.as_f64()
        .filter(|&n| n > 0. && n <= u32::MAX as f64)
        .unwrap_or_default() as u32
}
fn strings(v: &Value, field: &str) -> Vec<String> {
    let mut out = Vec::new();
    for value in list(v) {
        let s = value.as_str().unwrap_or_else(|| string(&value[field]));
        if !s.is_empty() && !out.iter().any(|x| x == s) {
            out.push(s.to_owned());
        }
    }
    out
}
fn modalities(v: &Value) -> Option<Vec<String>> {
    v.as_array().map(|_| kinds(&strings(v, "")))
}
fn input(m: &mut Model, types: Option<Vec<String>>) {
    m.image_input = types.as_ref().map(|a| a.iter().any(|s| s == "image"));
    m.images = m.image_input.unwrap_or_default();
    m.inputs = types;
}
fn apis(v: &Value) -> Vec<Protocol> {
    let mut out = vec![];
    for raw in list(v) {
        let path = string(raw).trim_end_matches('/');
        let api = match path.strip_prefix("/v1").unwrap_or(path) {
            "/chat/completions" => Protocol::Chat,
            "/responses" => Protocol::Responses,
            "/messages" => Protocol::Messages,
            _ => continue,
        };
        if !out.contains(&api) {
            out.push(api);
        }
    }
    out
}
fn draws(id: &str) -> bool {
    [
        "image",
        "imagen",
        "imagine",
        "dall-e",
        "flux",
        "seedream",
        "cogview",
        "stable-diffusion",
        "sdxl",
        "wanx",
        "kolors",
        "hidream",
        "banana",
        "sensenova-u1",
    ]
    .iter()
    .any(|s| id.contains(s))
}
fn valid_id(id: &str) -> bool {
    !id.trim().is_empty() && !id.contains(char::is_control)
}
fn display_name(id: &str, raw: &str) -> String {
    let name = crate::termsafe::line(raw);
    if name.is_empty() { id.into() } else { name }
}
fn make(id: &str, name: &str) -> Option<Model> {
    if !valid_id(id) {
        return None;
    }
    Some(Model {
        id: id.into(),
        name: display_name(id, name),
        ..Default::default()
    })
}
fn standard(r: &Value, format: Format) -> Option<Model> {
    let codex = !string(&r["slug"]).is_empty()
        && [
            "supported_reasoning_levels",
            "shell_type",
            "base_instructions",
        ]
        .iter()
        .all(|s| r.get(s).is_some());
    let id = [
        string(&r["id"]),
        string(&r["name"]),
        if codex { string(&r["slug"]) } else { "" },
    ]
    .into_iter()
    .find(|s| !s.is_empty())?;
    let display = string(&r["display_name"]);
    let name = string(&r["name"]);
    let mut m = make(
        id,
        if display.is_empty() && !name.contains(": ") {
            name
        } else {
            display
        },
    )?;
    let lower = id.to_lowercase();
    m.kind = match string(&r["kind"]) {
        _ if matches!(format, Format::Decisions | Format::Jev) => Kind::Decision,
        "decision" => Kind::Decision,
        "video" => Kind::Video,
        "image" => Kind::Image,
        _ if draws(&lower) && !lower.contains("deep-research") => Kind::Image,
        _ if format != Format::Remote && !Record::text_id(id) => return None,
        _ => Kind::Chat,
    };
    if format == Format::Remote {
        let label = string(&r["magpie_label"]);
        if !label.is_empty() {
            m.name = display_name(id, label);
            if display != label {
                m.plain = crate::termsafe::line(display);
            }
        }
        if let Some(search @ ("native" | "magpie")) = r["web_search"].as_str() {
            m.web_search = search.into();
        }
        m.cost = remote_price(&r["magpie_price"]);
    }
    m.context = number(&r["context_length"]);
    m.output = number(&r["max_output_tokens"]);
    m.efforts = strings(&r["supported_reasoning_levels"], "effort");
    m.tiers = strings(&r["service_tiers"], "id");
    m.apis = apis(&r["native_endpoints"]);
    if m.apis.is_empty() {
        m.apis = apis(&r["supported_endpoints"]);
    }
    if m.apis.is_empty() {
        m.apis = match string(&r["type_target"]) {
            "openai" => vec![Protocol::Chat, Protocol::Responses],
            "anthropic" => vec![Protocol::Messages],
            "gemini" => vec![Protocol::Chat],
            _ => vec![],
        };
    }
    input(&mut m, modalities(&r["modalities"]["input"]));
    if matches!(format, Format::Decisions | Format::Jev) {
        if m.context == 0 {
            m.context = number(&r["context_window"]);
        }
        if let Some(types) = modalities(&r["architecture"]["input_modalities"]) {
            input(&mut m, Some(types));
        }
    }
    m.outputs = modalities(&r["modalities"]["output"]);
    if codex {
        if m.context == 0 {
            m.context = number(&r["context_window"]);
        }
        let max = number(&r["max_context_window"]);
        if max > m.context {
            m.max_context = max;
        }
        if m.inputs.is_none() {
            input(&mut m, modalities(&r["input_modalities"]));
        }
        m.codex = to_raw_value(r).ok();
    }
    m.always_thinks = r["supports_thinking_type"] == "only"
        || r["supports_thinking_type"].is_null() && r["reasoning"]["type"] == "only";
    m.dynamic_tools = r["supports_dynamic_tools"]
        .as_bool()
        .or_else(|| r["tools"]["dynamic_load"].as_bool())
        .unwrap_or_default();
    m.default_effort = r["think_efforts"]["default_effort"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| string(&r["reasoning"]["effort"]["default"]))
        .into();
    Some(m)
}
fn remote_price(v: &Value) -> Option<Box<serde_json::value::RawValue>> {
    let sane = |row: &Value| {
        row.is_object()
            && [
                "input",
                "output",
                "cache_read",
                "cache_write",
                "cache_write_1h",
            ]
            .iter()
            .all(|k| row[k].is_null() || row[k].as_f64().is_some_and(|n| (0.0..=1e6).contains(&n)))
    };
    if !sane(v) || !(v["peak"].is_null() || v["peak"].is_string()) {
        return None;
    }
    if !v["tiers"].is_null() {
        for tier in v["tiers"].as_array()? {
            if !sane(tier) || tier["above"].as_i64().is_none_or(|n| n <= 0) {
                return None;
            }
        }
    }
    to_raw_value(v).ok()
}
fn gemini(r: &Value) -> Option<Model> {
    let methods = list(&r["supportedGenerationMethods"]);
    if !methods.is_empty() && !methods.iter().any(|v| v == "generateContent") {
        return None;
    }
    let name = string(&r["name"]);
    let mut m = make(
        name.strip_prefix("models/").unwrap_or(name),
        string(&r["displayName"]),
    )?;
    m.context = number(&r["inputTokenLimit"]);
    m.output = number(&r["outputTokenLimit"]);
    Some(m)
}
fn kilo(r: &Value, anonymous: bool) -> Option<Model> {
    let params = list(&r["supported_parameters"]);
    let outputs = list(&r["architecture"]["output_modalities"]);
    if !params.is_empty() && !params.iter().any(|v| v == "tools")
        || !outputs.is_empty() && !outputs.iter().any(|v| v == "text")
    {
        return None;
    }
    let mut m = make(string(&r["id"]), string(&r["name"]))?;
    m.free = r["isFree"] == true || m.id.ends_with(":free") || m.id == "kilo-auto/free";
    if anonymous && !m.free {
        return None;
    }
    m.context = number(&r["context_length"]);
    m.output = number(&r["top_provider"]["max_completion_tokens"]);
    if m.output == 0 {
        m.output = number(&r["max_completion_tokens"]);
    }
    m.reasoning = params.iter().any(|v| v == "reasoning");
    input(&mut m, modalities(&r["architecture"]["input_modalities"]));
    Some(m)
}
fn public(r: &Value) -> Option<Model> {
    let id = string(&r["model_id"]);
    if !draws(&id.to_lowercase())
        || !(string(&r["types"]).contains("image_generation")
            || string(&r["output_modalities"]).contains("image"))
    {
        return None;
    }
    let mut m = make(id, string(&r["model_name"]))?;
    m.released = string(&r["release_date"]).into();
    m.kind = Kind::Image;
    if string(&r["input_modalities"])
        .split(',')
        .any(|s| s == "image")
    {
        m.images = true;
        m.image_input = Some(true);
    }
    Some(m)
}
impl Page {
    pub fn decode(bytes: &[u8], format: Format, anonymous: bool) -> Result<Self, FetchError> {
        let doc: Value = serde_json::from_slice(bytes).map_err(|_| FetchError::Malformed)?;
        if !doc.is_object() || (!doc["error"].is_null() && doc["error"] != "") {
            return Err(FetchError::Malformed);
        }
        if format == Format::Cline {
            let mut models = vec![];
            for (name, free) in [("clinePass", false), ("free", true)] {
                for item in list(&doc[name]) {
                    if let Some(mut m) = make(string(&item["id"]), string(&item["name"]))
                        && !models.iter().any(|n: &Model| n.id == m.id)
                    {
                        m.free = free;
                        models.push(m);
                    }
                }
            }
            return Ok(Self { models, next: None });
        }
        let gem = format == Format::Gemini;
        let data = if gem || list(&doc["data"]).is_empty() && doc["models"].is_array() {
            &doc["models"]
        } else {
            &doc["data"]
        };
        let rows = data.as_array().ok_or(FetchError::Malformed)?;
        let mut models = Vec::with_capacity(rows.len());
        let names = matches!(format, Format::Jev | Format::Decisions)
            && list(&doc["models"])
                .iter()
                .any(|row| !string(&row["name"]).is_empty());
        let rows = if names { list(&doc["models"]) } else { rows };
        for row in rows {
            if row.is_null() {
                continue;
            }
            if !row.is_object()
                || ["id", "name"]
                    .iter()
                    .any(|k| !row[k].is_null() && !row[k].is_string())
            {
                return Err(FetchError::Malformed);
            }
            let model = match format {
                Format::Gemini => gemini(row),
                Format::Kilo => kilo(row, anonymous),
                Format::Public => public(row),
                _ => standard(row, format),
            };
            if let Some(mut m) = model {
                if names {
                    let id = string(&row["name"]);
                    if !valid_id(id) {
                        continue;
                    }
                    m.id = id.into();
                    m.name = display_name(id, id);
                } else if format == Format::Jev && !super::decision::jev(&m.id) {
                    continue;
                }
                models.push(m);
            }
        }
        let next = if gem {
            match &doc["nextPageToken"] {
                Value::Null => None,
                Value::String(s) => Some(s.clone()).filter(|s| !s.is_empty()),
                _ => return Err(FetchError::Malformed),
            }
        } else {
            match &doc["has_more"] {
                Value::Null | Value::Bool(false) => None,
                Value::Bool(true) => Some(string(&doc["last_id"]).into()),
                _ => return Err(FetchError::Malformed),
            }
        };
        Ok(Self { models, next })
    }
}

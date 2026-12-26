//! Assemble consecutive parts into Gemini turns. Function payloads remain
//! raw JSON through serialization, including nested calls in a role turn.
use super::{blocks, copy_text, kind, nonempty, syntax};
use crate::{array, messages::Fields, string};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Serialize;
use serde_json::{
    Value, json,
    value::{RawValue, to_raw_value},
};

#[derive(Serialize)]
pub(super) struct Turn {
    role: &'static str,
    parts: Vec<Box<RawValue>>,
}

fn push(out: &mut Vec<Turn>, role: &'static str, part: impl Serialize) {
    let part = to_raw_value(&part).expect("valid Gemini part");
    if let Some(t) = out.last_mut()
        && t.role == role
    {
        t.parts.push(part);
    } else {
        out.push(Turn {
            role,
            parts: vec![part],
        });
    }
}

fn children(raw: &RawValue) -> Vec<&RawValue> {
    if raw.get().starts_with('[') {
        serde_json::from_str(raw.get()).unwrap_or_default()
    } else {
        vec![raw]
    }
}

pub(super) fn turns(v: Value, raw: Option<&RawValue>) -> Result<Vec<Turn>, String> {
    let mut out = vec![];
    let Some(raw) = raw.filter(|_| !v.is_null()) else {
        return Err("input is required".into());
    };
    if let Some(text) = v.as_str() {
        push(&mut out, "user", json!({"text":text}));
        return Ok(out);
    }
    for (i, (item, raw)) in blocks("input", &v)?.iter().zip(children(raw)).enumerate() {
        let at = format!("input[{i}]");
        let role = item["role"].as_str();
        let target = match (role, string(&item["type"])) {
            (Some("model" | "assistant"), _) | (None, "model_output") => "model",
            (Some("user"), _) | (None, "user_input") => "user",
            (Some(s), _) => return Err(format!("{at}: unknown role {s:?}")),
            _ => {
                block(&mut out, item, raw, &at, BlockRole::default())?;
                continue;
            }
        };
        match &item["content"] {
            Value::Null => (),
            Value::String(t) => {
                if !t.is_empty() {
                    push(&mut out, target, json!({"text":t}));
                }
            }
            Value::Array(items) => {
                let fields: Fields = serde_json::from_str(raw.get()).map_err(|e| syntax(&e))?;
                for (j, (b, raw)) in items.iter().zip(children(fields["content"])).enumerate() {
                    let path = format!("{at}.content[{j}]");
                    if !b.is_object() {
                        return Err(format!("{path}: expected an object"));
                    }
                    block(
                        &mut out,
                        b,
                        raw,
                        &path,
                        BlockRole {
                            target: Some(target),
                            explicit: role.is_some(),
                        },
                    )?;
                }
            }
            _ => return Err(format!("{at}.content: expected a string or a list")),
        }
    }
    if out.is_empty() {
        return Err("input has nothing to send".into());
    }
    Ok(out)
}

#[derive(Default)]
struct BlockRole {
    target: Option<&'static str>,
    explicit: bool,
}

fn block(
    out: &mut Vec<Turn>,
    b: &Value,
    raw: &RawValue,
    at: &str,
    role: BlockRole,
) -> Result<(), String> {
    let user = role.target.unwrap_or("user");
    let model = role.target.unwrap_or("model");
    match string(&b["type"]) {
        "text" => {
            if let Some(t) = nonempty(&b["text"]) {
                push(out, user, json!({"text":t}));
            }
        }
        "image" | "audio" | "video" | "document" => push(out, user, media(b, at)?),
        "thought" => {
            let text: String = array(&b["summary"])
                .iter()
                .map(|s| string(&s["text"]))
                .collect();
            let mut p = json!({"text":text});
            copy_text(b, &mut p, &[("signature", "thoughtSignature")]);
            if !text.is_empty() {
                p["thought"] = true.into();
            } else if p["thoughtSignature"].is_null() {
                return Ok(());
            }
            push(out, model, p);
        }
        "function_call" => {
            let Some(name) = nonempty(&b["name"]) else {
                return Err(format!("{at}: a function_call needs a name"));
            };
            let fields: Fields = serde_json::from_str(raw.get()).map_err(|e| syntax(&e))?;
            let args = match &b["arguments"] {
                Value::Null => "{}",
                Value::String(s) if s.trim().is_empty() => "{}",
                Value::String(s) => {
                    let value: &RawValue = serde_json::from_str(s).map_err(|e| {
                        format!("{at}: arguments: {}", super::syntax_at(s.as_bytes(), &e))
                    })?;
                    if !value.get().starts_with('{') && value.get() != "null" {
                        let v: Value = serde_json::from_str(s).map_err(|e| syntax(&e))?;
                        return Err(format!(
                            "{at}: arguments: json: cannot unmarshal {} into Go value of type map[string]interface {{}}",
                            kind(&v)
                        ));
                    }
                    value.get()
                }
                _ => fields["arguments"].get(),
            };
            let call = Call {
                name,
                id: nonempty(&b["id"]),
                args: serde_json::from_str(args).map_err(|e| syntax(&e))?,
            };
            push(
                out,
                model,
                CallPart {
                    function_call: call,
                    thought_signature: nonempty(&b["signature"]),
                },
            );
        }
        "function_result" => {
            let fields: Fields = serde_json::from_str(raw.get()).map_err(|e| syntax(&e))?;
            let response = result(b, fields.get("result").copied(), at)?;
            push(
                out,
                if role.explicit { "user" } else { user },
                std::collections::BTreeMap::from([("functionResponse", response)]),
            );
        }
        t if t.ends_with("_call") || t.ends_with("_result") => (),
        t => return Err(format!("{at}: magpie doesn't serve {t:?}")),
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CallPart<'a> {
    function_call: Call<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thought_signature: Option<&'a str>,
}
#[derive(Serialize)]
struct Call<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a str>,
    args: &'a RawValue,
}
#[derive(Serialize)]
struct ResultPart<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a str>,
    response: Box<RawValue>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    parts: Vec<Value>,
}
fn result<'a>(b: &'a Value, raw: Option<&RawValue>, at: &str) -> Result<ResultPart<'a>, String> {
    let mut parts = vec![];
    let mut text = vec![];
    let v = &b["result"];
    let mut plain = v.is_array();
    for item in array(v) {
        match string(&item["type"]) {
            "text" => text.extend(nonempty(&item["text"])),
            "image" | "audio" | "video" | "document" => {
                parts.push(media(item, &format!("{at}.result"))?)
            }
            _ => {
                plain = false;
                parts.clear();
                break;
            }
        }
    }
    let mut response = if plain || v.is_null() {
        to_raw_value(&text.join("\n\n")).expect("string")
    } else {
        raw.expect("non-null result").to_owned()
    };
    let error = b["is_error"] == true;
    if error || !v.is_object() {
        let key = if error { "error" } else { "output" };
        response = to_raw_value(&std::collections::BTreeMap::from([(key, response)]))
            .expect("JSON result");
    }
    Ok(ResultPart {
        name: string(&b["name"]),
        id: nonempty(&b["call_id"]),
        response,
        parts,
    })
}

fn media(v: &Value, at: &str) -> Result<Value, String> {
    let typ = string(&v["type"]);
    let mime = nonempty(&v["mime_type"]);
    if let Some(data) = nonempty(&v["data"]) {
        let mt = mime
            .or_else(|| (typ == "image").then(|| image_type(data)))
            .ok_or_else(|| format!("{at}: {typ} data needs a mime_type"))?;
        return Ok(json!({"inlineData":{"mimeType":mt,"data":data}}));
    }
    let Some(uri) = nonempty(&v["uri"]) else {
        return Err(format!("{at}: {typ} needs data or a uri"));
    };
    let mt = mime.unwrap_or_else(|| {
        let path = uri.split('?').next().unwrap_or_default();
        match path
            .rsplit_once('.')
            .map(|p| p.1.to_ascii_lowercase())
            .as_deref()
            .unwrap_or_default()
        {
            "jpeg" | "jpg" => "image/jpeg",
            "webp" => "image/webp",
            "gif" => "image/gif",
            "png" => "image/png",
            "bmp" => "image/bmp",
            "svg" => "image/svg+xml",
            "avif" => "image/avif",
            "pdf" => "application/pdf",
            "txt" => "text/plain",
            "html" => "text/html",
            "csv" => "text/csv",
            "json" => "application/json",
            "mp4" => "video/mp4",
            "webm" => "video/webm",
            "mov" => "video/quicktime",
            "mp3" => "audio/mpeg",
            "wav" => "audio/wav",
            "ogg" => "audio/ogg",
            "flac" => "audio/flac",
            _ if typ == "image" => "image/png",
            _ => "",
        }
    });
    Ok(json!({"fileData":{"mimeType":mt,"fileUri":uri}}))
}
pub fn image_type(data: &str) -> &'static str {
    let bytes = STANDARD
        .decode(&data.as_bytes()[..data.len().min(64) / 4 * 4])
        .unwrap_or_default();
    match bytes.as_slice() {
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        b if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") => "image/gif",
        b if b.starts_with(b"RIFF") && b.get(8..15) == Some(b"WEBPVP8") => "image/webp",
        b if b.starts_with(b"BM") => "image/bmp",
        [0, 0, 1, 0, ..] | [0, 0, 2, 0, ..] => "image/x-icon",
        _ => "image/png",
    }
}

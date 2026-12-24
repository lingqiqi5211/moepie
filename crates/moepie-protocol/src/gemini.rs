//! Gemini's wire spelling and native request path. An SDK may use snake_case
//! outside application-owned data. Never apply this to arbitrary JSON keys.
use crate::{
    array,
    ir::*,
    messages::{Fields, field},
    signature, string,
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD},
};
use serde_json::{Value, json, value::RawValue};
use std::collections::HashMap;

fn camel(key: &str) -> String {
    let mut words = key.split('_');
    let mut name = words.next().unwrap_or_default().to_owned();
    for word in words {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            name.push(first.to_ascii_uppercase());
            name.push_str(chars.as_str());
        }
    }
    name
}

fn owned(k: &str) -> bool {
    matches!(
        k,
        "args"
            | "response"
            | "parameters"
            | "parametersJsonSchema"
            | "responseSchema"
            | "responseJsonSchema"
            | "labels"
    )
}

pub(crate) fn canonical(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(canonical),
        Value::Object(obj) => {
            for (k, mut val) in std::mem::take(obj) {
                let name = camel(&k);
                if !owned(&name) {
                    canonical(&mut val);
                }
                if name == k {
                    obj.insert(k, val);
                } else {
                    obj.entry(name).or_insert(val);
                }
            }
        }
        _ => (),
    }
}

pub(crate) fn standard(data: &str) -> String {
    let decoder = if data.contains(['-', '_']) {
        URL_SAFE_NO_PAD
    } else if data.len().is_multiple_of(4) {
        return data.into();
    } else {
        STANDARD_NO_PAD
    };
    decoder
        .decode(data.trim_end_matches('='))
        .map(|b| STANDARD.encode(b))
        .unwrap_or_else(|_| data.into())
}

pub(crate) fn native_tool(req: &mut Request, tool: &Value, google: bool) -> bool {
    let Some(fields) = tool.as_object() else {
        return false;
    };
    let mut native = false;
    for (k, v) in fields {
        let typed = !google && k == "type";
        let key = camel(if typed { string(v) } else { k });
        match key.as_str() {
            "functionDeclarations" => continue,
            "googleSearch" | "googleSearchRetrieval" | "webSearch" | "webSearchPreview" => {
                req.web_search = true
            }
            "urlContext"
            | "codeExecution"
            | "googleMaps"
            | "fileSearch"
            | "enterpriseWebSearch"
            | "computerUse"
            | "retrieval" => (),
            _ if !google => continue,
            _ => (),
        }
        native = true;
        if !matches!(
            key.as_str(),
            "googleSearch" | "googleSearchRetrieval" | "webSearch" | "webSearchPreview"
        ) {
            let data = if typed || v.is_null() {
                json!({})
            } else {
                v.clone()
            };
            req.google_tools.push(json!({(key):data}));
        }
    }
    native
}

pub(crate) fn code(part: &Value) -> Option<String> {
    if let Some(c) = part.get("executableCode").filter(|c| c.is_object()) {
        return Some(format!(
            "\n```{}\n{}\n```\n",
            string(&c["language"]).to_lowercase(),
            string(&c["code"]).trim_end_matches('\n')
        ));
    }
    let r = part.get("codeExecutionResult")?;
    let mut text = match string(&r["outcome"]) {
        "" | "OUTCOME_OK" => String::new(),
        s => format!("\n{s}:"),
    };
    let output = string(&r["output"]).trim_end_matches('\n');
    if !output.is_empty() {
        text.push_str(&format!("\n```\n{output}\n```\n"));
    }
    (!text.is_empty()).then_some(text)
}

/// Resolve a reference once per exchange. Keep the full ID if a referenced
/// file was lost or truncated. A real call and its answer must always agree.
pub fn restore(req: &mut Request, mut load: impl FnMut(&str) -> Option<String>) {
    let mut ids = HashMap::new();
    for p in req.turns.iter_mut().flat_map(|m| &mut m.parts) {
        match &mut p.content {
            Content::Call { id, .. } => {
                if let Some((raw, sig)) = signature::unsigned_id(id, &mut load) {
                    let raw = raw.to_owned();
                    ids.insert(std::mem::replace(id, raw.clone()), raw);
                    p.signature.get_or_insert(Opaque {
                        issuer: "gemini".into(),
                        data: sig,
                    });
                }
            }
            Content::Result { call_id, .. } => {
                if let Some(raw) = ids.get(call_id) {
                    call_id.clone_from(raw);
                } else if let Some((raw, _)) = signature::unsigned_id(call_id, &mut load) {
                    *call_id = raw.into();
                }
            }
            _ => (),
        }
    }
}

pub fn image_config(body: &[u8]) -> bool {
    serde_json::from_slice::<Fields>(body)
        .ok()
        .and_then(|f| serde_json::from_str::<Fields>(f.get("generationConfig")?.get()).ok())
        .and_then(|f| f.get("imageConfig").copied())
        .is_some_and(|v| v.get().starts_with('{'))
}

/// Native requests keep every byte when no edit is needed. Look up names
/// first so that an unnamed functionResponse can refer to any declared ID.
pub fn native(body: &[u8]) -> Option<Vec<u8>> {
    let raw: &RawValue = serde_json::from_slice(body).ok()?;
    let root: Fields = serde_json::from_str(raw.get()).ok()?;
    let mut names = HashMap::new();
    if let Some(contents) = root.get("contents") {
        for c in serde_json::from_str::<Vec<Fields>>(contents.get()).unwrap_or_default() {
            let Some(parts) = c.get("parts") else {
                continue;
            };
            for p in serde_json::from_str::<Vec<Fields>>(parts.get()).unwrap_or_default() {
                if let Some(f) = p.get("functionCall").or_else(|| p.get("function_call"))
                    && let Ok(f) = serde_json::from_str::<Fields>(f.get())
                {
                    let (id, name) = (field(&f, "id"), field(&f, "name"));
                    if !name.is_empty() && !id.is_empty() {
                        names.insert(id, name);
                    }
                }
            }
        }
    }
    Some(
        rewrite(raw, "", 0, &names)?
            .map(String::into_bytes)
            .unwrap_or_else(|| body.to_vec()),
    )
}

// Return a replacement only for parents with changed children. Application
// objects and scalars are copied from their RawValue, including number spelling.
fn rewrite(
    raw: &RawValue,
    key: &str,
    depth: usize,
    names: &HashMap<String, String>,
) -> Option<Option<String>> {
    if depth > 96 {
        return None;
    }
    let s = raw.get();
    let mut changed = false;
    let out = if s.starts_with('[') {
        let mut entries = Vec::new();
        for item in serde_json::from_str::<Vec<&RawValue>>(s).ok()? {
            let new = rewrite(item, key, depth + 1, names)?;
            changed |= new.is_some();
            entries.push(new.unwrap_or_else(|| item.get().into()));
        }
        format!("[{}]", entries.join(","))
    } else if s.starts_with('{') {
        let f: Fields = serde_json::from_str(s).ok()?;
        let missing = key == "functionResponse" && field(&f, "name").is_empty();
        let mut entries = Vec::new();
        if missing {
            let name = names.get(&field(&f, "id")).map_or("tool", String::as_str);
            entries.push(format!("\"name\":{}", json!(name)));
            changed = true;
        }
        let mut fields: Vec<_> = f.iter().collect();
        fields.sort_unstable_by_key(|(_, v)| v.get().as_ptr());
        for (k, v) in fields {
            let nk = camel(k);
            if (depth == 0 && matches!(k.as_str(), "stream" | "model"))
                || (missing && k == "name")
                || (&nk != k && f.contains_key(&nk))
            {
                changed = true;
                continue;
            }
            let new = if owned(&nk) {
                None
            } else if key == "inlineData" && nk == "data" && v.get().starts_with('"') {
                let data = field(&f, k);
                let normalized = standard(&data);
                (data != normalized).then(|| json!(normalized).to_string())
            } else {
                rewrite(v, &nk, depth + 1, names)?
            };
            changed |= new.is_some() || &nk != k;
            entries.push(format!(
                "{}:{}",
                json!(nk),
                new.as_deref().unwrap_or(v.get())
            ));
        }
        format!("{{{}}}", entries.join(","))
    } else {
        return Some(None);
    };
    Some(changed.then_some(out))
}

pub(crate) fn system(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.into();
    }
    array(v.get("parts").unwrap_or(v))
        .iter()
        .filter(|p| p["thought"] != true)
        .map(|p| string(&p["text"]))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

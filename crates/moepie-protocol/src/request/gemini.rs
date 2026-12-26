//! generateContentRequest decoding. IDs on functionResponse are optional.
//! Reserve all explicit IDs before synthesizing any, including future turns.
mod config;
mod turns;
use super::{InputError, arguments};
use crate::{
    Protocol, array,
    gemini::{canonical, code, native_tool, standard, system},
    ir::*,
    string, wire,
};
pub(crate) use config::generation;
pub use config::{draws, with_effort};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};

pub fn estimate(body: &[u8]) -> Option<usize> {
    let obj: crate::messages::Fields = serde_json::from_slice(body).ok()?;
    let inner = obj
        .get("generateContentRequest")
        .or_else(|| obj.get("generate_content_request"))
        .map_or(body, |v| v.get().as_bytes());
    let req = decode(wire::parse(inner, Protocol::Gemini).ok()?, false).ok()?;
    let mut bytes = super::encode::plain(&req.instructions).len();
    for p in req.turns.iter().flat_map(|m| &m.parts) {
        bytes += match &p.content {
            Content::Thinking(t) | Content::Text(t) => t.len(),
            Content::Call {
                name, arguments, ..
            } => name.len() + arguments.len(),
            Content::Result { parts, .. } => {
                p.result_name.len() + super::encode::plain(parts).len()
            }
            _ => 0,
        };
    }
    for t in req.tools {
        bytes += t.name.len() + t.description.len() + t.schema.map_or(0, |v| v.to_string().len());
    }
    Some(bytes / 4)
}

fn media(p: &Value) -> Option<Part> {
    let m = p.get("inlineData").or_else(|| p.get("fileData"))?;
    let mime = string(&m["mimeType"]);
    let data = standard(string(&m["data"]));
    let uri = string(&m["fileUri"]);
    let mut part: Part = if mime.starts_with("image/") {
        let url = if data.is_empty() {
            uri.into()
        } else {
            format!("data:{mime};base64,{data}")
        };
        Content::Image {
            url,
            detail: String::new(),
        }
    } else {
        Content::File {
            media_type: mime.into(),
            data,
            file_id: uri.into(),
        }
    }
    .into();
    part.media_type = mime.into();
    Some(part)
}

fn result(fr: &Value, id: String) -> Vec<Part> {
    let response = &fr["response"];
    let single = response.as_object().is_some_and(|f| f.len() == 1);
    let failed = single && response.get("error").is_some();
    let value = if failed {
        &response["error"]
    } else if single && response.get("output").is_some() {
        &response["output"]
    } else {
        response
    };
    let mut text = match value {
        Value::Null => String::new(),
        Value::String(t) => t.clone(),
        _ => value.to_string(),
    };
    let mut parts = Vec::new();
    let mut files = Vec::new();
    for p in array(&fr["parts"]) {
        if let Some(m) = media(p) {
            if matches!(m.content, Content::File { .. }) {
                files.push(m);
            } else {
                parts.push(m);
            }
        } else if let Some(t) = p["text"]
            .as_str()
            .filter(|s| !s.is_empty() && p["thought"] != true)
        {
            if !text.trim().is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(t);
        }
    }
    if !text.is_empty() {
        parts.insert(0, Content::Text(text).into());
    }
    let mut answer = Part::from(Content::Result {
        call_id: id,
        parts,
        failed,
    });
    answer.result_name = string(&fr["name"]).into();
    files.insert(0, answer);
    files
}

#[derive(Default)]
struct Calls {
    reserved: HashSet<String>,
    serial: usize,
    open: HashMap<String, VecDeque<String>>,
    last: HashMap<String, String>,
}
impl Calls {
    fn call(&mut self, fc: &Value) -> Content {
        let name = string(&fc["name"]).to_owned();
        let mut id = string(&fc["id"]).to_owned();
        if id.is_empty() {
            loop {
                self.serial += 1;
                id = format!("call_g_{}", self.serial);
                if !self.reserved.contains(&id) {
                    break;
                }
            }
        }
        self.last.insert(name.clone(), id.clone());
        self.open
            .entry(name.clone())
            .or_default()
            .push_back(id.clone());
        Content::Call {
            id,
            name,
            arguments: arguments(&fc["args"]),
        }
    }
    fn answer(&mut self, fr: &Value) -> String {
        let name = string(&fr["name"]);
        let id = string(&fr["id"]);
        if id.is_empty() {
            return self
                .open
                .get_mut(name)
                .and_then(VecDeque::pop_front)
                .or_else(|| self.last.get(name).cloned())
                .unwrap_or_default();
        }
        if let Some(q) = self.open.get_mut(name) {
            q.retain(|s| s != id);
        }
        id.into()
    }
}

fn contents(req: &mut Request, contents: &[Value]) -> Option<()> {
    let mut calls = Calls::default();
    for p in contents.iter().flat_map(|m| array(&m["parts"])) {
        for f in ["functionCall", "functionResponse"] {
            if let Some(id) = p[f]["id"].as_str() {
                calls.reserved.insert(id.into());
            }
        }
    }
    let mut previous_results = false;
    for m in contents {
        if !m.is_object() || !m["parts"].is_null() && !m["parts"].is_array() {
            return None;
        }
        let model = matches!(string(&m["role"]), "model" | "assistant");
        let mut result_seen = false;
        let mut started = false;
        let join = previous_results;
        previous_results = !array(&m["parts"]).is_empty()
            && array(&m["parts"])
                .iter()
                .all(|p| p["functionResponse"].is_object());
        for p in array(&m["parts"]) {
            let fc = &p["functionCall"];
            if let Some(fr) = p.get("functionResponse").filter(|v| v.is_object()) {
                result_seen = true;
                // Parallel responses may span multiple contents. Do not
                // close the batch after the first result-only turn.
                req.push(Role::User, result(fr, calls.answer(fr)), started || join);
                started = true;
                continue;
            }
            let role = if model && (!result_seen || fc.is_object()) {
                Role::Assistant
            } else {
                Role::User
            };
            let text = string(&p["text"]);
            let sig = string(&p["thoughtSignature"]);
            let mut part: Part = if fc.is_object() {
                calls.call(fc).into()
            } else if let Some(part) = media(p) {
                part
            } else if let Some(t) = code(p) {
                Content::Text(t).into()
            } else if p["thought"] == true {
                Content::Thinking(text.into()).into()
            } else if !text.is_empty() || !sig.is_empty() {
                Content::Text(text.into()).into()
            } else {
                continue;
            };
            if !sig.is_empty() {
                part.signature = Some(Opaque {
                    issuer: "gemini".into(),
                    data: sig.into(),
                });
            }
            req.push(role, vec![part], started);
            started = true;
        }
    }
    Some(())
}

pub(super) fn decode(mut v: Value, check_tools: bool) -> Result<Request, InputError> {
    if !v.is_object() {
        return Err(InputError::Invalid);
    }
    canonical(&mut v);
    let mut req = Request::default();
    let system = system(&v["systemInstruction"]);
    if !system.is_empty() {
        req.instructions.push(Content::Text(system).into());
    }
    if let Some(gc) = v.get("generationConfig").filter(|v| !v.is_null()) {
        config::parse(&mut req, gc).ok_or(InputError::Invalid)?;
    }
    if !v["contents"].is_null() && !v["contents"].is_array() {
        return Err(InputError::Invalid);
    }
    contents(&mut req, array(&v["contents"])).ok_or(InputError::Invalid)?;
    let f = &v["toolConfig"]["functionCallingConfig"];
    let mode = string(&f["mode"]).to_ascii_uppercase();
    let list = array(&f["allowedFunctionNames"]);
    let filter = matches!(mode.as_str(), "ANY" | "VALIDATED") && !list.is_empty();
    let names: HashSet<_> = list.iter().filter_map(Value::as_str).collect();
    for t in array(&v["tools"]) {
        native_tool(&mut req, t, true);
        for d in array(&t["functionDeclarations"]) {
            let name = string(&d["name"]);
            if filter && !names.contains(name) {
                continue;
            }
            req.tools.push(Tool {
                name: name.into(),
                description: string(&d["description"]).into(),
                schema: d
                    .get("parametersJsonSchema")
                    .cloned()
                    .or_else(|| d.get("parameters").map(config::schema)),
                strict: None,
                cache: None,
            });
        }
    }
    if check_tools && mode == "ANY" && filter && req.tools.is_empty() && !req.web_search {
        return Err(InputError::NoCallableTools);
    }
    req.choice = match mode.as_str() {
        "ANY" if list.len() == 1 && req.tools.len() == 1 => {
            Some(Choice::Named(req.tools[0].name.clone()))
        }
        "ANY" => Some(Choice::Required),
        "NONE" => Some(Choice::None),
        _ if f.is_object() => Some(Choice::Auto),
        _ => None,
    };
    Ok(req)
}

fn name(s: &str) -> String {
    match s.as_bytes().first() {
        Some(b'0'..=b'9' | b'-' | b'.' | b':') => format!("_x_{s}"),
        None => "tool".into(),
        _ => s.into(),
    }
}

pub(super) fn encode(req: &Request, model: &str) -> Vec<u8> {
    let system = super::encode::plain(&req.instructions);
    let contents = turns::encode(req, &system);
    let mut body = json!({"contents":(!contents.is_empty()).then_some(contents)});
    if !system.is_empty() {
        body["systemInstruction"] = json!({"parts":[{"text":system}]});
    }
    if !req.tools.is_empty() && !matches!(req.choice, Some(Choice::None)) {
        let decls=req.tools.iter().map(|t|{
            let mut d=json!({"name":name(&t.name),"parametersJsonSchema":t.schema.clone().unwrap_or_else(||json!({"type":"object","properties":{}}))});
            if !t.description.is_empty(){d["description"]=json!(t.description);}
            d
        }).collect::<Vec<_>>();
        body["tools"] = json!([{"functionDeclarations":decls}]);
        body["toolConfig"]["functionCallingConfig"] = match &req.choice {
            Some(Choice::Named(n)) => json!({"mode":"ANY","allowedFunctionNames":[name(n)]}),
            Some(Choice::Required) => json!({"mode":"ANY"}),
            _ => json!({"mode":"AUTO"}),
        };
    } else {
        let mut tools = Vec::new();
        if req.web_search {
            tools.push(json!({"googleSearch":{}}));
        }
        if model.to_ascii_lowercase().contains("gemini") && !draws(model) {
            tools.extend_from_slice(&req.google_tools);
        }
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
        }
    }
    let gc = config::encode(req, model);
    if gc.as_object().is_some_and(|m| !m.is_empty()) {
        body["generationConfig"] = gc;
    }
    wire::objects(&body, Protocol::Gemini).expect("validated function arguments")
}

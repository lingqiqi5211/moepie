//! Anthropic request conversion. Native requests use the byte edits in chat.rs.
mod turns;

use super::{cache, effort, encode::plain, text};
use crate::{
    anthropic_model, array,
    ir::*,
    messages::{self, Fields, call_id, original_id},
    string,
};
use serde_json::{Value, json, value::RawValue};

pub(super) fn thought(b: &Value) -> Option<Part> {
    let opaque = |data| Opaque {
        issuer: "anthropic".into(),
        data,
    };
    match string(&b["type"]) {
        "thinking" => {
            let mut p = Part::from(Content::Thinking(string(&b["thinking"]).into()));
            if let Some(s) = b["signature"].as_str().filter(|s| !s.is_empty()) {
                p.signature = Some(opaque(s.into()));
            }
            Some(p)
        }
        "redacted_thinking" => Some(Content::Redacted(opaque(b.to_string())).into()),
        _ => None,
    }
}

fn parts(v: &Value, result: bool) -> Option<Vec<Part>> {
    if let Some(s) = v.as_str() {
        return Some(vec![Content::Text(s.into()).into()]);
    }
    if v.is_null() {
        return Some(Vec::new());
    }
    let mut has_text = false;
    v.as_array()?
        .iter()
        .filter(|b| {
            matches!(
                string(&b["type"]),
                "text" | "image" | "tool_use" | "tool_result" | "thinking" | "redacted_thinking"
            ) || (result && b["type"] == "tool_reference")
        })
        .map(|b| {
            let content = match string(&b["type"]) {
                "text" => {
                    let s = match b.get("text")? {
                        Value::Null => "",
                        s => s.as_str()?,
                    };
                    has_text |= !s.is_empty();
                    Content::Text(s.into())
                }
                "tool_reference" => {
                    let prefix = if has_text { "\n" } else { "" };
                    let name = string(&b["tool_name"]);
                    has_text = true;
                    Content::Text(format!(
                        "{prefix}Tool {name} is loaded and can be called now."
                    ))
                }
                "image" => {
                    let src = &b["source"];
                    let url = match string(&src["type"]) {
                        "url" => src["url"].as_str()?.to_owned(),
                        "base64" => format!(
                            "data:{};base64,{}",
                            src["media_type"].as_str()?,
                            src["data"].as_str()?
                        ),
                        _ => return None,
                    };
                    Content::Image {
                        url,
                        detail: String::new(),
                    }
                }
                "tool_use" if !result => Content::Call {
                    id: original_id(b["id"].as_str()?),
                    name: b["name"].as_str()?.into(),
                    arguments: super::arguments(&b["input"]),
                },
                "tool_result" if !result => Content::Result {
                    call_id: original_id(b["tool_use_id"].as_str()?),
                    parts: parts(&b["content"], true)?,
                    failed: b["is_error"].as_bool().unwrap_or(false),
                },
                _ if !result => return thought(b),
                _ => return None,
            };
            let mut p = Part::from(content);
            p.cache = cache(b);
            Some(p)
        })
        .collect()
}

pub(super) fn decode(v: &Value, function_turns: bool) -> Option<Request> {
    if function_turns
        && ((!v["max_tokens"].is_null() && !v["max_tokens"].is_i64())
            || ["temperature", "top_p"]
                .iter()
                .any(|&k| !v[k].is_null() && !v[k].is_number()))
    {
        return None;
    }
    let mut req = Request {
        max_tokens: v["max_tokens"].as_u64(),
        temperature: v["temperature"].as_f64(),
        top_p: v["top_p"].as_f64(),
        ..Default::default()
    };
    if !matches!(
        v["system"],
        Value::Null | Value::String(_) | Value::Array(_)
    ) {
        return None;
    }
    req.instruction(&v["system"], false);
    if !v["stop_sequences"].is_null() {
        req.stop_sequences = serde_json::from_value(v["stop_sequences"].clone()).ok()?;
    }
    let turns = v["messages"].as_array()?;
    turns::decode(&mut req, turns, function_turns)?;
    for t in array(&v["tools"]) {
        req.web_search |= string(&t["type"]).starts_with("web_search");
        if !matches!(string(&t["type"]), "" | "custom") && t["input_schema"].is_null() {
            continue;
        }
        let name = t["name"].as_str()?;
        if name == "DeferredToolPlaceholder" {
            continue;
        }
        req.tools.push(Tool {
            name: name.into(),
            description: string(&t["description"]).into(),
            schema: t.get("input_schema").cloned(),
            strict: None,
            cache: cache(t),
        });
    }
    let choice = &v["tool_choice"];
    req.choice = match string(&choice["type"]) {
        "auto" => Some(Choice::Auto),
        "none" => Some(Choice::None),
        "any" => Some(Choice::Required),
        "tool" => Some(Choice::Named(choice["name"].as_str()?.into())),
        _ => None,
    };
    if choice["disable_parallel_tool_use"] == true {
        req.parallel = Some(false);
    }
    let config = &v["output_config"];
    if config["format"]["type"] == "json_schema" {
        req.format = Some(
            json!({"type":"json_schema","name":"response","schema":config["format"]["schema"]}),
        );
    }
    match string(&v["thinking"]["type"]) {
        "disabled" | "between_tools" => req.thinking = Some(false),
        "enabled" | "adaptive" => {
            req.thinking = Some(true);
            req.effort = effort(&config["effort"])
                .or_else(|| {
                    turns
                        .iter()
                        .rev()
                        .find_map(|m| effort(&m["output_config"]["effort"]))
                })
                .or_else(|| {
                    budget_effort(v["thinking"]["budget_tokens"].as_u64()?).map(String::from)
                });
        }
        _ => (),
    }
    Some(req)
}

/// Legacy local count uses UTF-8 bytes, including the original spelling of
/// schemas and tool inputs. It never charges for base64 images or tool IDs.
pub fn estimate(body: &[u8]) -> Option<usize> {
    let fields: Fields = serde_json::from_slice(body).ok()?;
    fn list<'a>(value: Option<&&'a RawValue>) -> Option<Vec<Fields<'a>>> {
        match value {
            None => Some(Vec::new()),
            Some(v) => serde_json::from_str(v.get()).ok(),
        }
    }
    let size = |f: &Fields<'_>, k: &str| f.get(k).map_or(0, |r| r.get().len());
    let words = |v: &RawValue| {
        serde_json::from_str(v.get())
            .ok()
            .map(|s: Value| text(&s).len())
    };
    let mut bytes = fields.get("system").and_then(|s| words(s)).unwrap_or(0);
    for m in list(fields.get("messages"))? {
        let content = m.get("content")?;
        if content.get().starts_with('"') {
            bytes += words(content)?;
            continue;
        }
        for b in list(Some(content))? {
            bytes += match messages::field(&b, "type").as_str() {
                "text" => messages::field(&b, "text").len(),
                "thinking" => messages::field(&b, "thinking").len(),
                "tool_use" => size(&b, "input") + messages::field(&b, "name").len(),
                "tool_result" => b.get("content").and_then(|r| words(r)).unwrap_or(0),
                _ => 0,
            };
        }
    }
    for t in list(fields.get("tools"))? {
        if !matches!(messages::field(&t, "type").as_str(), "" | "custom")
            && !t.contains_key("input_schema")
        {
            continue;
        }
        let name = messages::field(&t, "name");
        if name != "DeferredToolPlaceholder" {
            bytes +=
                name.len() + messages::field(&t, "description").len() + size(&t, "input_schema");
        }
    }
    Some(bytes / 4)
}

fn block(p: &Part) -> Option<Value> {
    let mut b = match &p.content {
        Content::Text(s) if s.trim().is_empty() => return None,
        Content::Text(s) => json!({"type":"text","text":s}),
        Content::File { .. } => json!({"type":"text","text":plain(std::slice::from_ref(p))}),
        Content::Image { url, .. } => {
            let src = if let Some((mime, data)) = url
                .strip_prefix("data:")
                .and_then(|s| s.split_once(";base64,"))
            {
                json!({"type":"base64","media_type":mime,"data":data})
            } else {
                json!({"type":"url","url":url})
            };
            json!({"type":"image","source":src})
        }
        Content::Call {
            id,
            name,
            arguments,
        } => {
            json!({"type":"tool_use","id":call_id(id),"name":name,"input":arguments})
        }
        Content::Result {
            call_id: id,
            parts,
            failed,
        } => {
            let content = if parts
                .iter()
                .any(|p| matches!(p.content, Content::Image { .. }))
            {
                Value::Array(parts.iter().filter_map(block).collect())
            } else {
                plain(parts).into()
            };
            let mut result =
                json!({"type":"tool_result","tool_use_id":call_id(id),"content":content});
            if *failed {
                result["is_error"] = true.into();
            }
            result
        }
        Content::Thinking(t) => {
            let sig = p.signature.as_ref().filter(|x| x.issuer == "anthropic")?;
            json!({"type":"thinking","thinking":t,"signature":sig.data})
        }
        Content::Redacted(s) if s.issuer == "anthropic" => serde_json::from_str(&s.data).ok()?,
        _ => return None,
    };
    if let Some(c) = &p.cache {
        b["cache_control"] = mark(c.ttl.as_deref() == Some("1h"));
    }
    Some(b)
}

fn mark(hour: bool) -> Value {
    if hour {
        json!({"type":"ephemeral","ttl":"1h"})
    } else {
        json!({"type":"ephemeral"})
    }
}

fn tools(out: &mut Value, req: &Request, boundary: &Value) {
    let mut defs = Vec::new();
    let empty = json!({"type":"object","properties":{}});
    for t in &req.tools {
        let mut tool = json!({"name":t.name,"description":t.description,"input_schema":super::schema::schema(t.schema.as_ref().unwrap_or(&empty))});
        if let Some(c) = &t.cache {
            tool["cache_control"] = mark(c.ttl.as_deref() == Some("1h"));
        }
        defs.push(tool);
    }
    let stubbed = defs.is_empty();
    if stubbed {
        let mut seen = std::collections::HashSet::new();
        for p in req.turns.iter().flat_map(|t| &t.parts) {
            if let Content::Call { name, .. } = &p.content
                && seen.insert(name)
            {
                defs.push(json!({"name":name,"description":"Called earlier in this conversation; not available now.","input_schema":empty}));
            }
        }
    }
    let Some(t) = defs.last_mut() else {
        return;
    };
    if out.get("system").is_none() && t["cache_control"].is_null() {
        t["cache_control"] = boundary.clone();
    }
    out["tools"] = Value::Array(defs);
    let mut choice = match &req.choice {
        _ if stubbed => json!({"type":"none"}),
        Some(Choice::None) => json!({"type":"none"}),
        Some(Choice::Named(n)) => json!({"type":"tool","name":n}),
        Some(Choice::Required) => json!({"type":"any"}),
        _ if req.parallel == Some(false) => json!({"type":"auto"}),
        _ => return,
    };
    if req.parallel == Some(false) && choice["type"] != "none" {
        choice["disable_parallel_tool_use"] = true.into();
    }
    out["tool_choice"] = choice;
}

pub fn budget_effort(tokens: u64) -> Option<&'static str> {
    match tokens {
        0 => None,
        1..=4096 => Some("low"),
        4097..=12000 => Some("medium"),
        12001..=24000 => Some("high"),
        _ => Some("xhigh"),
    }
}

/// Claude generations before adaptive thinking accept a budget alone.
pub fn budget_only(model: &str) -> bool {
    let version = version(model);
    version != (0, 0) && version < (4, 6)
}

pub(crate) fn version(model: &str) -> (u32, u32) {
    let lower = model.to_ascii_lowercase();
    let fields: Vec<_> = lower.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    for (i, s) in fields.iter().enumerate() {
        if !matches!(
            *s,
            "claude" | "sonnet" | "opus" | "haiku" | "fable" | "mythos"
        ) {
            continue;
        }
        if let Some(major) = fields
            .get(i + 1)
            .filter(|s| s.len() <= 2)
            .and_then(|s| s.parse().ok())
        {
            let minor = fields
                .get(i + 2)
                .filter(|s| s.len() <= 2)
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            return (major, minor);
        }
    }
    (0, 0)
}

fn generation(out: &mut Value, req: &Request, model: &str) {
    let limit = req.max_tokens.filter(|n| *n > 0);
    let mut max = limit.unwrap_or(16384);
    let think = req.thinking.unwrap_or(req.effort.is_some());
    let version = version(model);
    if think && version >= (4, 6) {
        out["thinking"] = json!({"type":"adaptive","display":"summarized"});
        if let Some(e) = &req.effort {
            out["output_config"]["effort"] = if e == "xhigh" && version == (4, 6) {
                "max".into()
            } else {
                json!(e)
            };
        }
    } else if think && max > 2048 {
        let mut budget = match req.effort.as_deref() {
            Some("low") => 4096,
            Some("high") => 24000,
            Some("max" | "xhigh") => 32000,
            _ => 10000,
        };
        if limit.is_some() {
            budget = budget.min(max - 1024);
        } else {
            max = max.max(budget + 4096);
        }
        out["thinking"] = json!({"type":"enabled","budget_tokens":budget});
    } else {
        if req.thinking == Some(false) {
            out["thinking"] = json!({"type":"disabled"});
        }
        if let Some(temp) = req.temperature {
            out["temperature"] = temp.into();
        } else if let Some(top) = req.top_p {
            out["top_p"] = top.into();
        }
    }
    if let Some(f) = &req.format
        && f["type"] == "json_schema"
    {
        out["output_config"]["format"] = json!({"type":"json_schema","schema":f["schema"]});
    }
    out["max_tokens"] = max.into();
    if !req.stop_sequences.is_empty() {
        out["stop_sequences"] = json!(req.stop_sequences);
    }
}

pub(super) fn encode(req: &Request, rules: crate::quirks::Rules<'_>) -> Vec<u8> {
    let model = rules.model_name();
    let replay = rules.replay(crate::Protocol::Messages);
    let mut turns: Vec<Value> = Vec::new();
    for t in &req.turns {
        let blocks: Vec<_> = t
            .parts
            .iter()
            .filter_map(|p| {
                if replay
                    && let Content::Thinking(s) = &p.content
                    && !s.is_empty()
                    && p.signature.as_ref().is_none_or(|x| x.issuer != "anthropic")
                {
                    return Some(json!({"type":"thinking","thinking":s}));
                }
                block(p)
            })
            .collect();
        if blocks.is_empty() {
            continue;
        }
        let role = if t.role == Role::Assistant {
            "assistant"
        } else {
            "user"
        };
        if let Some(last) = turns.last_mut().filter(|m| m["role"] == role) {
            last["content"].as_array_mut().unwrap().extend(blocks);
        } else {
            turns.push(json!({"role":role,"content":blocks}));
        }
    }
    let history = serde_json::to_string(&turns).expect("messages");
    if let Some(paired) = messages::pair(&history) {
        turns = serde_json::from_slice(&paired).expect("paired messages");
    }
    let boundary = mark(req.hour_marks && anthropic_model(model));
    if let Some(tail) = turns
        .last_mut()
        .and_then(|m| m["content"].as_array_mut())
        .and_then(|c| {
            c.iter_mut()
                .rev()
                .find(|b| !matches!(string(&b["type"]), "thinking" | "redacted_thinking"))
        })
        && tail["cache_control"].is_null()
    {
        tail["cache_control"] = boundary.clone();
    }
    let mut out = json!({"model":model,"messages":turns,"stream":true});
    let mut system = plain(&req.instructions);
    // Messages can request a schema natively, but needs a prompt for JSON mode.
    if req
        .format
        .as_ref()
        .is_some_and(|f| f["type"] == "json_object")
    {
        if !system.is_empty() {
            system.push_str("\n\n");
        }
        system.push_str("Respond with a single JSON object and nothing else.");
    }
    if !system.is_empty() {
        let sys = req
            .instructions
            .iter()
            .filter_map(|p| p.cache.as_ref())
            .next_back()
            .map_or_else(
                || boundary.clone(),
                |c| mark(c.ttl.as_deref() == Some("1h")),
            );
        out["system"] = json!([{"type":"text","text":system,"cache_control":sys}]);
    }
    generation(&mut out, req, model);
    rules.translated_level(&mut out, req.effort.as_deref());
    tools(&mut out, req, &boundary);
    crate::wire::messages(&out).expect("validated request arguments")
}

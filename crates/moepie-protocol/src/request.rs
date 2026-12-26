//! Decode only when the caller and upstream speak different protocols.
pub(crate) mod encode;
pub mod gemini;
pub(crate) mod history;
mod messages;
pub(crate) mod schema;
pub use messages::{budget_effort, budget_only, estimate};
pub(crate) mod tools;

use crate::{Protocol, array, ir::*, string};
use serde_json::{Value, json};

pub use crate::wire::images::{TextOnly, text_only};
pub use encode::{encode_for, upstream};
pub(crate) use messages::version;

#[derive(Debug, PartialEq, Eq)]
pub enum InputError {
    Invalid,
    PreviousResponse(String),
    ImageHandle,
    NoCallableTools,
}

/// Inspect native requests for routing only. Opaque Responses handles are
/// meaningful to the original upstream, never to a protocol converter.
pub fn for_routing(source: Protocol, bytes: &[u8]) -> Result<Request, InputError> {
    if source != Protocol::Responses {
        return parse(source, bytes);
    }
    let mut v = crate::wire::parse(bytes, source).map_err(|_| InputError::Invalid)?;
    if let Some(items) = v.get_mut("input").and_then(Value::as_array_mut) {
        for item in items {
            for field in ["content", "output"] {
                if let Some(parts) = item.get_mut(field).and_then(Value::as_array_mut) {
                    for part in parts.iter_mut().filter(|p| image_handle(p)) {
                        part["image_url"] = Value::String(String::new());
                    }
                }
            }
        }
    }
    decode(source, v, false).ok_or(InputError::Invalid)
}
fn image_handle(p: &Value) -> bool {
    p["type"] == "input_image" && string(&p["image_url"]).is_empty() && p["file_id"].is_string()
}

pub fn parse(source: Protocol, bytes: &[u8]) -> Result<Request, InputError> {
    read(source, bytes, false)
}

/// Gemini pairs its own function turns. Keep detached and late Messages
/// results intact, and keep the position of Responses' synthetic outputs.
pub fn for_upstream(source: Protocol, dest: Protocol, bytes: &[u8]) -> Result<Request, InputError> {
    read(source, bytes, dest == Protocol::Gemini)
}

fn read(source: Protocol, bytes: &[u8], function_turns: bool) -> Result<Request, InputError> {
    let v = crate::wire::parse(bytes, source).map_err(|_| InputError::Invalid)?;
    // Only a native Responses upstream can resolve this handle. Until we
    // can replay the stored turns, ask the client for the full history.
    if source == Protocol::Responses
        && let Some(id) = v["previous_response_id"]
            .as_str()
            .filter(|id| !id.is_empty())
    {
        return Err(InputError::PreviousResponse(id.to_owned()));
    }
    if source == Protocol::Responses
        && array(&v["input"]).iter().any(|item| {
            array(&item["content"])
                .iter()
                .chain(array(&item["output"]))
                .any(image_handle)
        })
    {
        return Err(InputError::ImageHandle);
    }
    if source == Protocol::Gemini {
        return gemini::decode(v, true);
    }
    decode(source, v, function_turns).ok_or(InputError::Invalid)
}

fn decode(source: Protocol, mut v: Value, function_turns: bool) -> Option<Request> {
    v.as_object()?;
    if source == Protocol::Responses {
        tools::search_history(&mut v)?;
    }
    if source == Protocol::Messages {
        return messages::decode(&v, function_turns);
    }
    tools::lift(&mut v, source)?;
    let mut request = Request::default();
    match source {
        Protocol::Messages | Protocol::Gemini => unreachable!(),
        Protocol::Chat => {
            request.max_tokens = v["max_completion_tokens"]
                .as_u64()
                .filter(|n| *n != 0)
                .or(v["max_tokens"].as_u64());
            request.effort = effort(&v["reasoning_effort"]);
            request.thinking = request
                .effort
                .as_ref()
                .map(|_| !off(&v["reasoning_effort"]));
            request.stop_sequences = match &v["stop"] {
                Value::String(s) if !s.is_empty() => vec![s.clone()],
                Value::Array(_) => serde_json::from_value(v["stop"].take()).ok()?,
                _ => Vec::new(),
            };
            let format = &v["response_format"];
            if format["type"] == "json_schema" && format["json_schema"].is_object() {
                let mut flat = format["json_schema"].clone();
                flat["type"] = json!("json_schema");
                request.format = Some(flat);
            } else if format["type"] == "json_object" {
                request.format = Some(format.clone());
            }
            let messages = std::mem::take(v["messages"].as_array_mut()?);
            for (m, interrupted) in history::normalize_chat(messages).entries() {
                chat_turn(&mut request, m, interrupted)?;
            }
        }
        Protocol::Responses => {
            request.max_tokens = v["max_output_tokens"].as_u64();
            request.instruction(&v["instructions"], false);
            request.effort = effort(&v["reasoning"]["effort"]);
            request.thinking = v["reasoning"]
                .is_object()
                .then(|| !off(&v["reasoning"]["effort"]));
            request.hour_marks = v["prompt_cache_retention"] != "in_memory";
            let format = &v["text"]["format"];
            if matches!(string(&format["type"]), "json_object" | "json_schema") {
                request.format = Some(format.clone());
            }
            // readResponsesFor decodes an explicit JSON null into the zero
            // value of a Go string. Missing input still fails validation.
            if matches!(v.get("input"), Some(Value::String(_) | Value::Null)) {
                let text = string(&v["input"]);
                request.push(Role::User, vec![Content::Text(text.into()).into()], true);
            } else {
                let mut replied = false;
                let items = std::mem::take(v["input"].as_array_mut()?);
                for (item, interrupted) in history::normalize_responses(items).entries() {
                    if item["type"] == "configuration_update" && v["reasoning"].is_object() {
                        if let Some(next) = effort(&item["reasoning"]["effort"]) {
                            request.effort = Some(next);
                            request.thinking = Some(!off(&item["reasoning"]["effort"]));
                        }
                        continue;
                    }
                    responses_item(
                        &mut request,
                        item,
                        ResponseHistory {
                            replied,
                            interrupted: interrupted && !function_turns,
                        },
                    )?;
                    replied |= item["role"] == "assistant"
                        || matches!(
                            string(&item["type"]),
                            "function_call"
                                | "function_call_output"
                                | "custom_tool_call"
                                | "custom_tool_call_output"
                                | "reasoning"
                        );
                }
            }
        }
    }
    request.temperature = v["temperature"].as_f64();
    request.top_p = v["top_p"].as_f64();
    request.parallel = v["parallel_tool_calls"].as_bool();
    request.cache_key = v["prompt_cache_key"].as_str().map(str::to_owned);
    request.tier = v["service_tier"].as_str().map(str::to_owned);
    tools::parse(&mut request, &v, source)?;
    if source == Protocol::Chat {
        request.web_search |= v["web_search_options"].is_object();
    }
    Some(request)
}

impl Request {
    fn push(&mut self, role: Role, parts: Vec<Part>, merge: bool) {
        if merge
            && let Some(last) = self.turns.last_mut()
            && last.role == role
        {
            last.parts.extend(parts);
        } else {
            self.turns.push(Turn { role, parts });
        }
    }

    fn instruction(&mut self, content: &Value, replied: bool) {
        if replied {
            if let Some(part) = reminder(content) {
                self.push(Role::User, vec![part], true);
            }
            return;
        }
        let mut blocks = parts(content)
            .into_iter()
            .filter(|part| matches!(&part.content, Content::Text(s) if !s.is_empty()))
            .peekable();
        if blocks.peek().is_some() && !self.instructions.is_empty() {
            self.instructions.push(Content::Text("\n\n".into()).into());
        }
        self.instructions.extend(blocks);
    }
}

fn reminder(content: &Value) -> Option<Part> {
    let text = text(content);
    (!text.is_empty())
        .then(|| Content::Text(format!("<system-reminder>\n{text}\n</system-reminder>")).into())
}

fn off(v: &Value) -> bool {
    string(v).trim().eq_ignore_ascii_case("none")
}

fn effort(v: &Value) -> Option<String> {
    normalized_effort(v.as_str()?)
}

pub(crate) fn normalized_effort(s: &str) -> Option<String> {
    let value = s.trim().to_ascii_lowercase();
    match value.as_str() {
        "minimal" | "none" => Some("low".into()),
        "ultra" => Some("max".into()),
        "low" | "medium" | "high" | "xhigh" | "max" => Some(value),
        _ => None,
    }
}

pub(crate) fn text(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.into();
    }
    array(v).iter().map(|part| string(&part["text"])).collect()
}

pub(crate) fn reasoning(m: &Value) -> String {
    for field in ["reasoning_content", "reasoning"] {
        if let Some(s) = m[field].as_str().filter(|s| !s.is_empty()) {
            return s.into();
        }
    }
    array(&m["reasoning_details"])
        .iter()
        .map(|part| {
            part["text"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| string(&part["summary"]))
        })
        .collect()
}

fn cache(v: &Value) -> Option<CacheBoundary> {
    (v["cache_control"]["type"] == "ephemeral").then(|| CacheBoundary {
        ttl: v["cache_control"]["ttl"].as_str().map(str::to_owned),
    })
}

fn parts(v: &Value) -> Vec<Part> {
    if let Some(s) = v.as_str() {
        return vec![Content::Text(s.into()).into()];
    }
    array(v)
        .iter()
        .filter_map(|p| {
            let content = match string(&p["type"]) {
                "text" | "input_text" | "output_text" => Content::Text(p["text"].as_str()?.into()),
                "image_url" | "input_image" => {
                    let image = &p["image_url"];
                    let url = image.as_str().or_else(|| image["url"].as_str())?;
                    let detail = image["detail"]
                        .as_str()
                        .unwrap_or_else(|| string(&p["detail"]));
                    Content::Image {
                        url: url.into(),
                        detail: detail.trim().to_ascii_lowercase(),
                    }
                }
                "file" => attachment(&p["file"])?,
                "input_audio" => {
                    let audio = &p["input_audio"];
                    let data = audio["data"].as_str().filter(|s| !s.is_empty())?;
                    let format = string(&audio["format"]).trim().to_ascii_lowercase();
                    let media_type = match format.as_str() {
                        "" => "audio/wav".into(),
                        "mpeg" => "audio/mp3".into(),
                        f if f.contains('/') => format,
                        f => format!("audio/{f}"),
                    };
                    Content::File {
                        media_type,
                        data: data.into(),
                        file_id: String::new(),
                    }
                }
                "thinking" => Content::Thinking(text(&p["thinking"])),
                _ => return None,
            };
            let mut part = Part::from(content);
            part.cache = cache(p);
            Some(part)
        })
        .collect()
}

fn attachment(file: &Value) -> Option<Content> {
    let mut data = string(&file["file_data"]);
    let mut mime = "";
    if let Some((head, body)) = data.strip_prefix("data:").and_then(|s| s.split_once(',')) {
        mime = head.split(';').next().unwrap_or_default();
        data = body;
    }
    let file_id = if data.is_empty() {
        file["file_id"].as_str().filter(|s| !s.is_empty())?
    } else {
        ""
    };
    if mime.is_empty() {
        mime = match string(&file["filename"])
            .rsplit('.')
            .next()?
            .to_ascii_lowercase()
            .as_str()
        {
            "pdf" => "application/pdf",
            "txt" => "text/plain",
            "json" => "application/json",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "csv" => "text/csv",
            _ => "application/octet-stream",
        };
    }
    Some(Content::File {
        media_type: mime.into(),
        data: data.into(),
        file_id: file_id.into(),
    })
}

fn result(id: &Value, output: &Value, interrupted: bool) -> Part {
    let mut content = parts(output);
    if content.is_empty() && !output.is_null() && !output.is_array() {
        content.push(Content::Text(output.to_string()).into());
    }
    let mut result = Part::from(Content::Result {
        call_id: string(id).into(),
        parts: content,
        failed: interrupted,
    });
    result.interrupted = interrupted;
    result
}

pub(crate) fn arguments(v: &Value) -> String {
    if v.is_object() {
        return v.to_string();
    }
    let s = string(v).trim();
    if s.is_empty() {
        return "{}".into();
    }
    if s.starts_with('{') && serde_json::from_str::<serde::de::IgnoredAny>(s).is_ok() {
        return s.into();
    }
    json!({"input":s}).to_string()
}

fn chat_turn(req: &mut Request, m: &Value, interrupted: bool) -> Option<()> {
    match m["role"].as_str()? {
        "system" | "developer" => req.instruction(&m["content"], false),
        "user" => req.push(Role::User, parts(&m["content"]), false),
        "assistant" => {
            let mut all = Vec::new();
            let thought = reasoning(m);
            if !thought.is_empty() {
                all.push(Content::Thinking(thought).into());
            }
            all.extend(parts(&m["content"]));
            for c in array(&m["tool_calls"]) {
                let f = tools::definition(c);
                let arguments = if c["type"] == "custom" {
                    json!({"input":f["input"].as_str()?}).to_string()
                } else {
                    arguments(&f["arguments"])
                };
                all.push(
                    Content::Call {
                        id: string(&c["id"]).into(),
                        name: tools::name(f, "")?,
                        arguments,
                    }
                    .into(),
                );
            }
            req.push(Role::Assistant, all, false);
        }
        "tool" => req.push(
            Role::User,
            vec![result(&m["tool_call_id"], &m["content"], interrupted)],
            false,
        ),
        _ => return None,
    }
    Some(())
}

struct ResponseHistory {
    replied: bool,
    interrupted: bool,
}

fn responses_item(req: &mut Request, item: &Value, history: ResponseHistory) -> Option<()> {
    let ResponseHistory {
        replied,
        interrupted,
    } = history;
    match string(&item["type"]) {
        "message" | "" => match item["role"].as_str()? {
            "system" | "developer" => req.instruction(&item["content"], replied),
            "assistant" => req.push(Role::Assistant, parts(&item["content"]), true),
            "user" => req.push(Role::User, parts(&item["content"]), true),
            _ => return None,
        },
        kind @ ("function_call" | "custom_tool_call") => {
            let call = Content::Call {
                id: string(&item["call_id"]).into(),
                name: tools::name(item, "")?,
                arguments: if kind == "custom_tool_call" {
                    json!({"input":item["input"].as_str()?}).to_string()
                } else {
                    arguments(&item["arguments"])
                },
            };
            req.push(Role::Assistant, vec![call.into()], true);
        }
        "function_call_output" | "custom_tool_call_output" => req.push(
            Role::User,
            vec![result(&item["call_id"], &item["output"], interrupted)],
            true,
        ),
        "reasoning" => {
            if let Some(block) = crate::messages::unseal(string(&item["encrypted_content"])) {
                req.push(Role::Assistant, vec![messages::thought(&block)?], true);
                return Some(());
            }
            let mut thought = text(&item["content"]);
            if thought.is_empty() {
                thought = text(&item["summary"]);
            }
            let mut content = Vec::new();
            if !thought.is_empty() {
                content.push(Content::Thinking(thought).into());
            }
            if let Some(data) = item["encrypted_content"].as_str() {
                content.push(
                    Content::Redacted(Opaque {
                        issuer: "responses".into(),
                        data: data.into(),
                    })
                    .into(),
                );
            }
            req.push(Role::Assistant, content, true);
        }
        "agent_message" => req.push(Role::User, parts(&item["content"]), true),
        _ => {}
    }
    Some(())
}

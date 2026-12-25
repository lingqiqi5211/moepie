use super::{history::MISSING, tools};
use crate::{Protocol, ir::*, quirks::Rules, string};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// Request a stream even for a JSON consumer. Both paths then use the same
/// usage accounting, stop conditions and tool-call assembly.
pub fn upstream(req: &Request, dest: Protocol, model: &str) -> Vec<u8> {
    encode_for(req, dest, Rules::new("", "", model))
}
pub fn encode_for(req: &Request, dest: Protocol, rules: Rules<'_>) -> Vec<u8> {
    let model = rules.model_name();
    if dest == Protocol::Gemini {
        return super::gemini::encode(req, model);
    }
    if dest == Protocol::Messages {
        return super::messages::encode(req, model, rules.replay(dest));
    }
    let chat = dest == Protocol::Chat;
    let mut out = json!({"model":model,"stream":true});
    if chat {
        out["messages"] = Value::Array(chat_messages(req, rules));
        out["stream_options"] = json!({"include_usage":true});
    } else {
        out["input"] = Value::Array(responses_input(req, rules.replay(dest)));
        out["store"] = false.into();
        if !req.instructions.is_empty() {
            out["instructions"] = plain(&req.instructions).into();
        }
    }
    if let Some(n) = req.max_tokens.filter(|n| *n > 0) {
        out[if chat {
            "max_tokens"
        } else {
            "max_output_tokens"
        }] = n.into();
    }
    if let Some(t) = req.temperature {
        out["temperature"] = t.into();
    }
    if let Some(p) = req.top_p {
        out["top_p"] = p.into();
    }
    if let Some(key) = &req.cache_key {
        out["prompt_cache_key"] = json!(key);
    }
    if let Some(tier) = &req.tier {
        out["service_tier"] = json!(tier);
    }
    if chat && !req.stop_sequences.is_empty() {
        out["stop"] = json!(req.stop_sequences);
    }
    if !chat && req.thinking == Some(true) && req.effort.is_none() {
        out["reasoning"] = json!({"summary":"auto"});
    }
    if let Some(effort) = &req.effort {
        if chat {
            out["reasoning_effort"] = json!(effort);
        } else {
            out["reasoning"] = json!({"effort":effort,"summary":"auto"});
        }
    }
    if let Some(format) = &req.format {
        if !chat {
            out["text"] = json!({"format":format});
        } else if format["type"] == "json_schema" {
            let mut schema = format.clone();
            if let Some(fields) = schema.as_object_mut() {
                fields.remove("type");
            }
            out["response_format"] = json!({"type":"json_schema","json_schema":schema});
        } else {
            out["response_format"] = format.clone();
        }
    }
    if chat {
        rules.chat_settings(req, &mut out);
    }
    tools::write(req, dest, &mut out);
    serde_json::to_vec(&out).expect("JSON value")
}

fn attachment(media_type: &str, file_id: &str) -> String {
    if file_id.is_empty() {
        format!("[attachment {media_type}]")
    } else {
        format!("[attachment {media_type}: {file_id}]")
    }
}

pub(super) fn plain(parts: &[Part]) -> String {
    let mut text = String::new();
    for part in parts {
        match &part.content {
            Content::Text(t) => text.push_str(t),
            Content::File {
                media_type,
                file_id,
                ..
            } => text.push_str(&attachment(media_type, file_id)),
            _ => {}
        }
    }
    text
}

fn media(part: &Part, chat: bool, assistant: bool) -> Option<Value> {
    match &part.content {
        Content::Text(t) => {
            let kind = if chat {
                "text"
            } else if assistant {
                "output_text"
            } else {
                "input_text"
            };
            Some(json!({"type":kind,"text":t}))
        }
        Content::File {
            media_type,
            file_id,
            ..
        } => {
            let kind = if chat {
                "text"
            } else if assistant {
                "output_text"
            } else {
                "input_text"
            };
            Some(json!({"type":kind,"text":attachment(media_type, file_id)}))
        }
        Content::Image { url, detail } if !assistant => {
            if chat {
                let mut im = json!({"url":url});
                match detail.as_str() {
                    "original" => im["detail"] = "high".into(),
                    "auto" | "low" | "high" => im["detail"] = json!(detail),
                    _ => {}
                }
                Some(json!({"type":"image_url","image_url":im}))
            } else {
                let detail = match detail.as_str() {
                    "low" | "high" | "original" => detail.as_str(),
                    _ => "auto",
                };
                Some(json!({"type":"input_image","image_url":url,"detail":detail}))
            }
        }
        _ => None,
    }
}

fn content(parts: &[Part], chat: bool) -> Value {
    if parts
        .iter()
        .any(|p| matches!(p.content, Content::Image { .. }))
    {
        Value::Array(parts.iter().filter_map(|p| media(p, chat, false)).collect())
    } else {
        plain(parts).into()
    }
}

fn responses_input(req: &Request, replay: bool) -> Vec<Value> {
    let mut out = Vec::new();
    let mut pending = Vec::new();
    let mut answers = HashSet::new();
    let gaps = super::history::unanswered(req, false);
    for (i, turn) in req.turns.iter().enumerate() {
        let assistant = turn.role == Role::Assistant;
        if assistant {
            missing(&mut out, &mut pending);
        }
        let mut parts = Vec::new();
        let flush = |out: &mut Vec<Value>, parts: &mut Vec<Value>| {
            if parts.is_empty() {
                return;
            }
            let role = if assistant { "assistant" } else { "user" };
            out.push(json!({"type":"message","role":role,"content":std::mem::take(parts)}));
        };
        for (j, part) in turn.parts.iter().enumerate() {
            if let Some(item) = media(part, false, assistant) {
                if !assistant && parts.is_empty() {
                    missing(&mut out, &mut pending);
                }
                parts.push(item);
                continue;
            }
            match &part.content {
                Content::Call {
                    id,
                    name,
                    arguments,
                } => {
                    flush(&mut out, &mut parts);
                    let id = if id.is_empty() {
                        format!("call_{}", out.len())
                    } else {
                        id.clone()
                    };
                    out.push(json!({"type":"function_call","call_id":id,"name":name,"arguments":arguments}));
                    answers.remove(&id);
                    if gaps.contains(&(i, j)) {
                        pending.push(id);
                    }
                }
                Content::Thinking(s) if replay && !s.is_empty() => {
                    flush(&mut out, &mut parts);
                    out.push(json!({"type":"reasoning","summary":[],"content":[{"type":"reasoning_text","text":s}]}));
                }
                Content::Result {
                    call_id,
                    parts: result,
                    ..
                } => {
                    flush(&mut out, &mut parts);
                    if call_id.is_empty() || answers.insert(call_id.clone()) {
                        out.push(json!({"type":"function_call_output","call_id":call_id,"output":content(result,false)}));
                    }
                }
                _ => {}
            }
        }
        flush(&mut out, &mut parts);
    }
    missing(&mut out, &mut pending);
    out
}

fn missing(out: &mut Vec<Value>, pending: &mut Vec<String>) {
    for id in pending.drain(..) {
        out.push(json!({"type":"function_call_output","call_id":id,"output":MISSING}));
    }
}

fn chat_messages(req: &Request, rules: Rules<'_>) -> Vec<Value> {
    let mut out = Vec::new();
    if !req.instructions.is_empty() {
        out.push(json!({"role":"system","content":plain(&req.instructions)}));
    }
    let mut pending = Vec::new();
    let mut interrupted = false;
    let mut tool_media = false;
    for turn in &req.turns {
        if turn.role == Role::Assistant {
            tool_media = false;
            let text = plain(&turn.parts);
            let mut calls = Vec::new();
            for part in &turn.parts {
                if let Content::Call {
                    id,
                    name,
                    arguments,
                } = &part.content
                {
                    let id = if id.is_empty() {
                        format!("call_{}_{}", out.len(), calls.len())
                    } else {
                        id.clone()
                    };
                    let mut call = json!({"id":id,"type":"function","function":{"name":name,"arguments":arguments}});
                    rules.call(&mut call, part);
                    calls.push(call);
                    pending.push(id);
                }
            }
            if text.trim().is_empty() && calls.is_empty() {
                interrupted = true;
                continue;
            }
            interrupted = false;
            let mut msg = json!({"role":"assistant"});
            if !text.is_empty() {
                msg["content"] = text.into();
            }
            if !calls.is_empty() {
                msg["tool_calls"] = Value::Array(calls);
            }
            rules.assistant(&turn.parts, &mut msg);
            out.push(msg);
        } else {
            let before = out.len();
            let had_images = chat_results(&mut out, &mut pending, &turn.parts);
            if (interrupted || tool_media)
                && before > 0
                && out[before - 1]["role"] == "user"
                && out.len() == before + 1
                && out[before]["role"] == "user"
                && !turn
                    .parts
                    .iter()
                    .any(|p| matches!(p.content, Content::Result { .. }))
            {
                let mut next = out.pop().unwrap();
                super::history::append_user(&mut out, next["content"].take());
                // After a silent assistant, the reference folds the entire
                // following user run. An image note only owns the next turn.
                if interrupted {
                    continue;
                }
            }
            tool_media = had_images;
            interrupted = false;
        }
    }
    chat_results(&mut out, &mut pending, &[]);
    out
}

// A Responses user turn can mix results and input, with results in any order.
// Chat requires exactly one tool message for each preceding call.
fn chat_results(out: &mut Vec<Value>, pending: &mut Vec<String>, parts: &[Part]) -> bool {
    let mut by_id = HashMap::new();
    let mut order = Vec::new();
    for part in parts {
        if let Content::Result { call_id, parts, .. } = &part.content {
            by_id.entry(call_id.as_str()).or_insert_with(|| {
                order.push(call_id);
                (parts, part.result_name.as_str())
            });
        }
    }
    let mut images = Vec::new();
    // Chat emits the available results in call order, then the missing ones.
    pending.sort_by_key(|id| !by_id.contains_key(id.as_str()));
    for id in pending.drain(..) {
        let mut result = MISSING.to_owned();
        if let Some((parts, name)) = by_id.remove(id.as_str()) {
            result = plain(parts);
            let media: Vec<_> = parts
                .iter()
                .filter(|p| matches!(p.content, Content::Image { .. }))
                .filter_map(|p| media(p, true, false))
                .collect();
            if !media.is_empty() {
                if !result.is_empty() {
                    result.push_str("\n\n");
                }
                result.push_str("[The tool returned images. They follow in the next message.]");
                let label = if name.is_empty() {
                    format!("tool call {id}")
                } else {
                    format!("{name} (tool call {id})")
                };
                images.push(json!({"type":"text","text":format!("[From the result of {label}:]")}));
                images.extend(media);
            }
        }
        out.push(json!({"role":"tool","tool_call_id":id,"content":result}));
    }
    for id in order {
        if let Some((result, _)) = by_id.remove(id.as_str()) {
            // Orphan results become user input. Keep their images with the
            // original text even though Chat has no matching tool message.
            if result
                .iter()
                .any(|p| matches!(p.content, Content::Image { .. }))
            {
                out.push(json!({"role":"user","content":content(result,true)}));
                continue;
            }
            let text = plain(result);
            let text = if text.trim().is_empty() {
                "Tool result received."
            } else {
                &text
            };
            if let Some(last) = out
                .last_mut()
                .filter(|m| m["role"] == "user" && m["content"].is_string())
            {
                last["content"] = format!("{}\n\n{text}", string(&last["content"])).into();
            } else {
                out.push(json!({"role":"user","content":text}));
            }
        }
    }
    if !images.is_empty() {
        images.extend(parts.iter().filter_map(|p| media(p, true, false)));
        out.push(json!({"role":"user","content":images}));
        return parts
            .iter()
            .all(|p| matches!(p.content, Content::Result { .. }));
    } else if parts.iter().any(|p| {
        matches!(
            p.content,
            Content::Text(_) | Content::File { .. } | Content::Image { .. }
        )
    }) {
        out.push(json!({"role":"user","content":content(parts,true)}));
    }
    false
}

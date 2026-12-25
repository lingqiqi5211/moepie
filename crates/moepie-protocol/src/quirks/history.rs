//! Only inspect conversation items. Nested tool data may contain the same keys.
use super::{
    body::remove,
    vendor::{Rules, Vendor},
};
use crate::{array, request, string};
use serde_json::{Value, json};

pub(super) fn chat(rules: Rules<'_>, v: &mut Value) {
    let Some(turns) = v.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let mut after = false;
    for m in turns {
        if !m.is_object() {
            continue;
        }
        let assistant = m["role"] == "assistant";
        match string(&m["role"]) {
            "tool" => after = true,
            "user" => after = false,
            _ => (),
        }
        if rules.vendor == Vendor::Mistral {
            let thought = request::reasoning(m);
            remove(m, &["reasoning", "reasoning_content", "reasoning_details"]);
            if assistant && !thought.trim().is_empty() {
                let mut parts =
                    vec![json!({"type":"thinking","thinking":[{"type":"text","text":thought}]})];
                match m["content"].take() {
                    Value::Array(a) => parts.extend(a),
                    Value::String(s) if !s.is_empty() => {
                        parts.push(json!({"type":"text","text":s}))
                    }
                    Value::Null | Value::String(_) => (),
                    other => parts.push(other),
                }
                m["content"] = Value::Array(parts);
            }
            continue;
        }
        let details = rules.vendor == Vendor::Kimi && m.get("reasoning_details").is_some();
        let replay = rules.deepseek()
            && assistant
            && (after || !array(&m["tool_calls"]).is_empty())
            && !m["reasoning_content"].is_string();
        if details || replay {
            let thought = request::reasoning(m);
            if replay || string(&m["reasoning_content"]).is_empty() && !thought.is_empty() {
                m["reasoning_content"] = if thought.is_empty() {
                    " ".into()
                } else {
                    thought.into()
                };
                remove(m, &["reasoning"]);
            }
            if details {
                remove(m, &["reasoning_details"]);
            }
        }
    }
}

fn reasoning(text: &str) -> Value {
    json!([{"type":"reasoning_text","text":text}])
}
fn step(item: &Value) -> bool {
    let kind = string(&item["type"]);
    kind == "reasoning"
        || kind.ends_with("_call")
        || matches!(kind, "message" | "") && item["role"] == "assistant"
}
fn lead(items: &mut Vec<Value>) {
    let mut after = false;
    let mut iter = std::mem::take(items).into_iter().peekable();
    while let Some(item) = iter.peek() {
        if !step(item) {
            let k = string(&item["type"]);
            if k.ends_with("_output") {
                after = true;
            } else if k == "message" || k.is_empty() && item["role"].is_string() {
                after = false;
            }
            items.push(iter.next().unwrap());
            continue;
        }
        let start = items.len();
        let mut called = false;
        let mut first = None;
        while let Some(mut m) = iter.next_if(step) {
            called |= string(&m["type"]).ends_with("_call");
            if m["type"] == "reasoning" {
                first.get_or_insert(items.len());
                if !array(&m["content"])
                    .iter()
                    .any(|c| c["type"] == "reasoning_text" && !string(&c["text"]).is_empty())
                {
                    let text = request::text(&m["summary"]);
                    m["content"] = reasoning(if text.is_empty() { " " } else { &text });
                }
            }
            items.push(m);
        }
        if called || after {
            if let Some(i) = first {
                items[start..=i].rotate_right(1);
            } else {
                items.insert(
                    start,
                    json!({"type":"reasoning","summary":[],"content":reasoning(" ")}),
                );
            }
        }
    }
}

pub(super) fn responses(rules: Rules<'_>, v: &mut Value) {
    let xai = rules.vendor == Vendor::Xai;
    if xai && array(&v["tools"]).is_empty() {
        remove(v, &["tool_choice"]);
    }
    // The Cyber program. Codex itself names it to OpenAI alone.
    if rules.vendor != Vendor::OpenAi {
        remove(v, &["access_programs"]);
    }
    let store = v["store"] == true;
    let Some(items) = v.get_mut("input").and_then(Value::as_array_mut) else {
        return;
    };
    if rules.replay(crate::Protocol::Responses) {
        lead(items);
    } else if matches!(rules.vendor, Vendor::OpenAi | Vendor::Azure) {
        items.retain(|m| {
            m["type"] != "reasoning"
                || (store || !string(&m["encrypted_content"]).is_empty())
                    && array(&m["content"]).is_empty()
        });
        return;
    }
    for m in items {
        if xai && m["type"] == "reasoning" && m["content"].is_null() {
            remove(m, &["content"]);
        }
        if matches!(rules.vendor, Vendor::DeepSeek | Vendor::Azure)
            || crate::vendor::chatgpt(rules.host)
        {
            continue;
        }
        let key = match string(&m["type"]) {
            "message" | "" => "content",
            "function_call_output" | "custom_tool_call_output" => "output",
            _ => continue,
        };
        if let Some(parts) = m.get_mut(key).and_then(Value::as_array_mut) {
            for p in parts {
                if p["type"] == "input_image" && p["detail"] == "original" {
                    p["detail"] = "high".into();
                }
            }
        }
    }
}

pub(super) fn messages(v: &mut Value) {
    let Some(turns) = v.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let mut after = false;
    for m in turns {
        let assistant = m["role"] == "assistant";
        let prev = std::mem::take(&mut after);
        let Some(parts) = m.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        if !assistant {
            after = !parts.is_empty() && parts.iter().all(|p| p["type"] == "tool_result");
            continue;
        }
        let mut thought = false;
        let mut called = false;
        let blank = || json!({"type":"thinking","thinking":" "});
        parts.retain_mut(|p| {
            match string(&p["type"]) {
                "thinking" => thought = true,
                "tool_use" => called = true,
                "redacted_thinking" if thought => return false,
                "redacted_thinking" => {
                    *p = blank();
                    thought = true;
                }
                _ => (),
            }
            true
        });
        if (called || prev) && !thought {
            parts.insert(0, blank());
        }
    }
}

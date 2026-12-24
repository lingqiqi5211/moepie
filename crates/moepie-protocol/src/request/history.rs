//! Repairs for interrupted or split history. Return the original wire slice
//! when an exchange is already valid, including provider-specific metadata.
use crate::{array, string};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};

pub(crate) const MISSING: &str =
    "[The result of this tool call is unavailable: the turn was interrupted.]";

// A reply can arrive in a later user turn, even after ordinary text. Scan
// backwards so an ID reused in a later exchange cannot answer an earlier one.
pub(super) fn unanswered(
    req: &crate::ir::Request,
    skip_placeholders: bool,
) -> HashSet<(usize, usize)> {
    use crate::ir::Content;
    let mut replies = HashSet::new();
    let mut missing = HashSet::new();
    for (i, turn) in req.turns.iter().enumerate().rev() {
        for (j, p) in turn.parts.iter().enumerate().rev() {
            match &p.content {
                Content::Result { call_id, .. } if !skip_placeholders || !p.interrupted => {
                    replies.insert(call_id.as_str());
                }
                Content::Call { id, .. } if !replies.remove(id.as_str()) => {
                    missing.insert((i, j));
                }
                _ => {}
            }
        }
    }
    missing
}

// Keep provenance out of the wire object. A real tool may return the same
// text as MISSING, and a call ID can be used again in a later turn.
#[derive(Default)]
pub(crate) struct History {
    pub(crate) items: Vec<Value>,
    interrupted: HashSet<usize>,
}

impl History {
    pub(super) fn entries(&self) -> impl Iterator<Item = (&Value, bool)> {
        self.items
            .iter()
            .enumerate()
            .map(|(i, item)| (item, self.interrupted.contains(&i)))
    }

    fn append_missing(&mut self, missing: &mut Vec<Value>) {
        let start = self.items.len();
        self.items.append(missing);
        self.interrupted.extend(start..self.items.len());
    }
}

pub(crate) fn tools(raw: &str) -> Option<Vec<u8>> {
    if !raw.contains("\"name\"") {
        return None;
    }
    let mut tools: Vec<Value> = serde_json::from_str(raw).ok()?;
    let mut changed = false;
    for tool in &mut tools {
        if tool["function"].is_object()
            || !tool["name"].is_string()
            || !matches!(string(&tool["type"]), "" | "function")
        {
            continue;
        }
        let mut f = serde_json::Map::new();
        let obj = tool.as_object_mut()?;
        for key in ["name", "description", "strict", "parameters"] {
            if let Some(value) = obj.remove(key) {
                f.insert(key.into(), value);
            }
        }
        for key in ["inputSchema", "input_schema"] {
            if let Some(schema) = obj.remove(key) {
                f.entry("parameters").or_insert(schema);
            }
        }
        tool["type"] = "function".into();
        tool["function"] = Value::Object(f);
        changed = true;
    }
    changed.then(|| serde_json::to_vec(&tools).expect("JSON tools"))
}

fn plain_text(content: &Value) -> Option<String> {
    let parts = content.as_array().filter(|p| !p.is_empty())?;
    let mut text = String::new();
    for (i, p) in parts.iter().enumerate() {
        if p["type"] != "text" || p.as_object()?.len() != 2 {
            return None;
        }
        if i > 0 {
            text.push('\n');
        }
        text.push_str(p["text"].as_str()?);
    }
    Some(text)
}

fn silent(m: &Value) -> bool {
    m["role"] == "assistant"
        && m["prefix"] != true
        && m["partial"] != true
        && m["function_call"].is_null()
        && m["audio"].is_null()
        && string(&m["refusal"]).is_empty()
        && (m["tool_calls"].is_null() || m["tool_calls"].as_array().is_some_and(Vec::is_empty))
        && (m["content"].is_null()
            || m["content"].as_str().is_some_and(|s| s.trim().is_empty())
            || m["content"].as_array().is_some_and(|parts| {
                parts.iter().all(|part| {
                    part["type"] == "text"
                        && part["text"].as_str().is_some_and(|s| s.trim().is_empty())
                })
            }))
}

fn user_parts(v: Value) -> Vec<Value> {
    match v {
        Value::Array(parts) => parts,
        Value::String(s) if !s.trim().is_empty() => vec![json!({"type":"text","text":s})],
        _ => Vec::new(),
    }
}

pub(super) fn append_user(out: &mut Vec<Value>, content: Value) {
    if let Some(prev) = out.last_mut().filter(|m| {
        m["role"] == "user"
            && m.as_object().is_some_and(|m| m.len() == 2)
            && (m["content"].is_string() || m["content"].is_array())
    }) && (content.is_string() || content.is_array())
    {
        if let (Value::String(a), Value::String(b)) = (&mut prev["content"], &content) {
            a.push_str("\n\n");
            a.push_str(b);
        } else {
            let mut parts = user_parts(prev["content"].take());
            parts.extend(user_parts(content));
            prev["content"] = Value::Array(parts);
        }
    } else {
        out.push(json!({"role":"user","content":content}));
    }
}

// IDs must survive a repeated request. Bind anonymous results in call order
// before looking up answers by ID, so two anonymous calls remain distinct.
pub(super) fn assign_ids(messages: &mut [Value]) {
    let mut unnamed = VecDeque::new();
    let mut taken: HashSet<String> = messages
        .iter()
        .flat_map(|m| array(&m["tool_calls"]))
        .filter_map(|c| c["id"].as_str().map(str::to_owned))
        .collect();
    for (i, m) in messages.iter_mut().enumerate() {
        if m["role"] == "assistant" {
            unnamed.clear();
        }
        if m["role"] == "assistant"
            && let Some(calls) = m.get_mut("tool_calls").and_then(Value::as_array_mut)
        {
            for (j, c) in calls.iter_mut().enumerate() {
                if c.is_object() && string(&c["id"]).is_empty() {
                    let mut id = format!("call_{i}_{j}");
                    while !taken.insert(id.clone()) {
                        id.push('_');
                    }
                    unnamed.push_back(id.clone());
                    c["id"] = id.into();
                }
            }
        } else if m["role"] == "tool"
            && string(&m["tool_call_id"]).is_empty()
            && let Some(id) = unnamed.pop_front()
        {
            m["tool_call_id"] = id.into();
        }
    }
}

pub(crate) fn chat(raw: &str) -> Option<Vec<u8>> {
    if !["\"assistant\"", "\"tool\"", "\"text\""]
        .iter()
        .any(|s| raw.contains(s))
    {
        return None;
    }
    let messages: Vec<Value> = serde_json::from_str(raw).ok()?;
    let mut normalized = normalize_chat(messages.clone()).items;
    if messages == normalized {
        return None;
    }
    for m in &mut normalized {
        if m["role"] == "developer" {
            m["role"] = "system".into();
        }
    }
    Some(serde_json::to_vec(&normalized).expect("JSON messages"))
}

pub(crate) fn normalize_chat(mut messages: Vec<Value>) -> History {
    assign_ids(&mut messages);
    let mut turns: Vec<Value> = Vec::new();
    let mut cut = false;
    for mut m in messages {
        if let Some(text) = plain_text(&m["content"]) {
            m["content"] = text.into();
        }
        if silent(&m) {
            cut = true;
            continue;
        }
        if cut && m["role"] == "user" && m.as_object().is_some_and(|m| m.len() == 2) {
            append_user(&mut turns, m["content"].take());
        } else if m["role"] == "assistant"
            && !array(&m["tool_calls"]).is_empty()
            && string(&m["content"]).is_empty()
            && !m["content"].is_array()
            && let Some(last) = turns
                .last_mut()
                .filter(|a| a["role"] == "assistant" && !array(&a["tool_calls"]).is_empty())
        {
            last["tool_calls"]
                .as_array_mut()
                .unwrap()
                .append(m["tool_calls"].as_array_mut().unwrap());
        } else {
            turns.push(m);
        }
        cut = false;
    }
    let mut history = History::default();
    let out = &mut history.items;
    let mut it = turns.into_iter().peekable();
    while let Some(mut m) = it.next() {
        if m["role"] == "tool" {
            let text = super::text(&m["content"]);
            append_user(
                out,
                if text.trim().is_empty() {
                    "Tool result received.".into()
                } else {
                    text.into()
                },
            );
            continue;
        }
        let ids: Vec<_> = array(&m["tool_calls"])
            .iter()
            .filter_map(|c| c["id"].as_str().map(str::to_owned))
            .collect();
        out.push(m.take());
        if ids.is_empty() {
            continue;
        }
        let mut results = HashMap::new();
        let mut sequence = Vec::new();
        let mut held = Vec::new();
        let expected: HashSet<_> = ids.iter().map(String::as_str).collect();
        while let Some(next) = it.next_if(|n| match string(&n["role"]) {
            "tool" => expected.contains(string(&n["tool_call_id"])),
            "developer" | "system" => true,
            _ => false,
        }) {
            if next["role"] == "tool" {
                let id = string(&next["tool_call_id"]).to_owned();
                results.entry(id.clone()).or_insert_with(|| {
                    sequence.push(id);
                    next
                });
            } else {
                held.push(next);
            }
        }
        // Preserve the original order of an already complete parallel batch.
        let order = if results.len() == ids.len() {
            sequence
        } else {
            ids
        };
        for id in order {
            if let Some(result) = results.remove(&id) {
                out.push(result);
            } else {
                history.interrupted.insert(out.len());
                out.push(json!({"role":"tool","tool_call_id":id,"content":MISSING}));
            }
        }
        out.extend(held);
    }
    history
}

pub(crate) fn responses(raw: &str) -> Option<Vec<u8>> {
    if !raw.contains("_call") && !raw.contains(crate::messages::MARK) {
        return None;
    }
    let items: Vec<Value> = serde_json::from_str(raw).ok()?;
    let mut normalized = normalize_responses(items.clone()).items;
    // A switch of upstream must not replay Claude's envelope to OpenAI.
    normalized.retain_mut(|item| {
        if item["type"] == "reasoning"
            && string(&item["encrypted_content"]).starts_with(crate::messages::MARK)
        {
            item.as_object_mut().unwrap().remove("encrypted_content");
            return !crate::array(&item["summary"]).is_empty()
                || !crate::array(&item["content"]).is_empty();
        }
        true
    });
    (items != normalized).then(|| serde_json::to_vec(&normalized).expect("JSON input"))
}

pub(super) fn normalize_responses(items: Vec<Value>) -> History {
    // A user message can arrive between two results of the same batch.
    // Keep it behind both results, but never move it across a later call.
    let mut answers: HashMap<String, usize> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        if matches!(
            string(&item["type"]),
            "function_call_output" | "custom_tool_call_output"
        ) {
            answers.insert(string(&item["call_id"]).to_owned(), i);
        }
    }
    let mut history = History::default();
    let mut held = Vec::new();
    let mut missing = Vec::new();
    let mut until = 0;
    let mut run: Vec<Value> = Vec::new();
    let mut leading = Vec::new();
    let mut answering = false;
    for (i, mut item) in items.into_iter().enumerate() {
        let id = string(&item["call_id"]);
        let kind = string(&item["type"]);
        match kind {
            "function_call" | "custom_tool_call" if !id.is_empty() => {
                if let Some(last) = answers.get(id).filter(|&&end| end > i) {
                    until = until.max(*last);
                } else {
                    missing.push(
                        json!({"type":format!("{kind}_output"),"call_id":id,"output":MISSING}),
                    );
                }
            }
            "function_call_output" | "custom_tool_call_output" if id.is_empty() => {
                let mut content = item["output"].take();
                if !content.is_array() {
                    let text = content
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Tool result received.");
                    content = json!([{"type":"input_text","text":text}]);
                }
                for part in content.as_array_mut().into_iter().flatten() {
                    if part["type"] == "input_image" && !part["detail"].is_string() {
                        part["detail"] = "auto".into();
                    }
                }
                item = json!({"type":"message","role":"user","content":content});
                if i < until {
                    held.push(item);
                    continue;
                }
                history.append_missing(&mut missing);
            }
            "function_call_output" | "custom_tool_call_output" => answering = true,
            "reasoning" if i < until && !answering => {}
            "message" | "" if i < until && !answering && item["role"] == "assistant" => {
                // Assistant commentary between parallel calls belongs to the
                // same step. Keep any preceding reasoning with its message.
                let end = run.len();
                let mut start = end;
                while start > 0 && run[start - 1]["type"] == "reasoning" {
                    start -= 1;
                }
                leading.extend(run.drain(start..));
                leading.push(item);
                continue;
            }
            _ if i < until => {
                held.push(item);
                continue;
            }
            _ => history.append_missing(&mut missing),
        }
        if i < until {
            run.push(item);
        } else {
            history.items.append(&mut leading);
            history.items.append(&mut run);
            history.items.push(item);
            if !held.is_empty() {
                history.append_missing(&mut missing);
            }
            history.items.append(&mut held);
            answering = false;
        }
    }
    history.append_missing(&mut missing);
    history
}

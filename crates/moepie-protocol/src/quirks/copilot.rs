//! Copilot client headers and account-only request repairs.
use crate::Protocol;
use serde_json::{
    Value,
    value::{RawValue, to_raw_value},
};
use std::collections::{BTreeMap, HashSet};

pub const EDITOR_USER_AGENT: &str = "GitHubCopilotChat/0.68.0";
pub const EDITOR: [(&str, &str); 4] = [
    ("editor-version", "vscode/1.140.0"),
    ("editor-plugin-version", "copilot-chat/0.68.0"),
    ("copilot-integration-id", "vscode-chat"),
    ("user-agent", EDITOR_USER_AGENT),
];
pub const API_VERSION: &str = "2026-01-09";
pub const CLI: [(&str, &str); 4] = [
    ("editor-version", "copilot/1.0.88"),
    ("copilot-integration-id", "copilot-developer-cli"),
    ("x-github-api-version", "2026-07-01"),
    ("user-agent", "copilot/1.0.88"),
];

pub fn user_initiated(body: &[u8]) -> bool {
    let Ok(body) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    if let Some(message) = body["messages"].as_array().and_then(|m| m.last()) {
        return message["role"] == "user"
            && !message["content"].as_array().is_some_and(|blocks| {
                !blocks.is_empty() && blocks.iter().all(|b| b["type"] == "tool_result")
            });
    }
    body["input"].is_string()
        || body["input"]
            .as_array()
            .and_then(|m| m.last())
            .is_some_and(|m| m["role"] == "user")
}

pub fn has_image(body: &[u8]) -> bool {
    [
        b"\"image_url\"".as_slice(),
        b"\"input_image\"",
        b"\"type\":\"image\"",
    ]
    .iter()
    .any(|part| body.windows(part.len()).any(|w| w == *part))
}

pub fn with_chunk_object(frame: &[u8], value: &Value) -> Option<Vec<u8>> {
    if value.get("object").is_some() || !value["choices"].is_array() {
        return None;
    }
    let mut start = 0;
    for line in frame.split_inclusive(|byte| *byte == b'\n') {
        if let Some(data) = line.strip_prefix(b"data:") {
            let object = data.trim_ascii_start();
            if object.starts_with(b"{") {
                let at = start + line.len() - object.len() + 1;
                let mut output = frame[..at].to_vec();
                output.extend_from_slice(b"\"object\":\"chat.completion.chunk\",");
                output.extend_from_slice(&frame[at..]);
                return Some(output);
            }
            if !object.is_empty() {
                return None;
            }
        }
        start += line.len();
    }
    None
}

pub fn tools(wire: Protocol, model: &str, body: Vec<u8>) -> Vec<u8> {
    if wire != Protocol::Chat || !model.to_ascii_lowercase().contains("gemini") {
        return body;
    }
    let Ok(mut fields) = serde_json::from_slice::<BTreeMap<String, Box<RawValue>>>(&body) else {
        return body;
    };
    let Some(mut tools) = fields
        .get("tools")
        .and_then(|v| serde_json::from_str::<Vec<Value>>(v.get()).ok())
    else {
        return body;
    };
    let mut seen = HashSet::new();
    let before = tools.len();
    tools.retain(|tool| {
        tool["function"]["name"]
            .as_str()
            .is_none_or(|name| name.is_empty() || seen.insert(name.to_owned()))
    });
    let mut changed = before != tools.len();
    for tool in &mut tools {
        changed |= prune(tool);
    }
    if changed && let Ok(raw) = to_raw_value(&tools) {
        fields.insert("tools".into(), raw);
        return serde_json::to_vec(&fields).unwrap_or(body);
    }
    body
}

fn prune(node: &mut Value) -> bool {
    match node {
        Value::Object(map) => {
            let mut changed = false;
            if let Some(Value::Array(mut required)) = map.get("required").cloned() {
                let before = required.len();
                required.retain(|name| {
                    name.as_str().is_none_or(|name| {
                        map.get("properties").is_some_and(|p| p.get(name).is_some())
                    })
                });
                changed = required.len() != before;
                if changed {
                    if required.is_empty() {
                        map.remove("required");
                    } else {
                        map.insert("required".into(), Value::Array(required));
                    }
                }
            }
            for val in map.values_mut() {
                changed |= prune(val);
            }
            changed
        }
        Value::Array(values) => {
            let mut changed = false;
            for value in values {
                changed |= prune(value);
            }
            changed
        }
        _ => false,
    }
}

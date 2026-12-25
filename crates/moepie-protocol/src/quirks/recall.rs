//! Fill only missing reasoning on a matching assistant call. Keep raw JSON
//! outside that field, including large numbers in user data and tool results.
use crate::{array, chat::span, messages::Fields, request, string, wire};
use serde_json::{Value, value::RawValue};
use std::{collections::HashMap, sync::Arc};

pub fn recall(body: Vec<u8>, mut lookup: impl FnMut(&str, &str) -> Option<Arc<str>>) -> Vec<u8> {
    if memchr::memmem::find(&body, b"tool_calls").is_none() {
        return body;
    }
    let Some(messages) = serde_json::from_slice::<Fields>(&body)
        .ok()
        .and_then(|f| serde_json::from_str::<Vec<&RawValue>>(f.get("messages")?.get()).ok())
    else {
        return body;
    };
    let mut edits = vec![];
    let mut budget = 32 << 20;
    for raw in messages {
        if !raw.get().contains("tool_calls") {
            continue;
        }
        let Ok(m) = serde_json::from_str::<Value>(raw.get()) else {
            continue;
        };
        if m["role"] != "assistant" || !matches!(request::reasoning(&m).as_str(), "" | " ") {
            continue;
        }
        // Keep the allocation alive across separately locked lookups. A
        // concurrent eviction must not let another turn reuse its address.
        let mut seen = HashMap::new();
        let mut text = String::new();
        for c in array(&m["tool_calls"]) {
            let Some(t) = lookup(string(&c["id"]), string(&c["function"]["name"])) else {
                continue;
            };
            let std::collections::hash_map::Entry::Vacant(slot) = seen.entry(Arc::as_ptr(&t))
            else {
                continue;
            };
            let t = slot.insert(t);
            if t.len() > budget {
                return body;
            }
            budget -= t.len();
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(t);
        }
        if text.is_empty() {
            continue;
        }
        let Ok(fields) = serde_json::from_str::<Fields>(raw.get()) else {
            continue;
        };
        let mut value = serde_json::to_vec(&text).expect("string");
        let at = if let Some(old) = fields.get("reasoning_content") {
            span(&body, old)
        } else {
            let end = span(&body, raw).end - 1;
            value = [br#","reasoning_content":"#.as_slice(), &value].concat();
            end..end
        };
        edits.push((at, value));
    }
    if edits.is_empty() {
        body
    } else {
        wire::apply(&body, edits)
    }
}

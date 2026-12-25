//! A relay may answer with a flattened name or with the original pair but
//! no seal metadata. Only the current request can establish that mapping.
use crate::{array, request::tools, string};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Names(HashMap<String, (String, String)>);
impl Names {
    pub(super) fn read(body: &[u8]) -> Self {
        let mut names = Self::default();
        if memchr::memmem::find(body, b"namespace").is_none() {
            return names;
        }
        let Ok(q) = serde_json::from_slice::<Value>(body) else {
            return names;
        };
        let mut add = |space: &str, tool: &Value| {
            if !matches!(space, "" | "functions")
                && let Some(key) = tools::name(tool, space)
            {
                names
                    .0
                    .insert(key, (space.to_owned(), string(&tool["name"]).to_owned()));
            }
        };
        for group in array(&q["tools"])
            .iter()
            .filter(|g| g["type"] == "namespace")
        {
            for f in array(&group["tools"])
                .iter()
                .filter(|f| f["type"] == "function")
            {
                add(string(&group["name"]), f);
            }
        }
        for item in array(&q["input"]) {
            add(string(&item["namespace"]), item);
        }
        names
    }
    pub(super) fn restore(&self, item: &mut Value) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let ns = string(&item["namespace"]);
        let flat = ns.is_empty();
        let Some(key) = tools::name(item, "") else {
            return false;
        };
        let Some((space, name)) = self.0.get(&key) else {
            return false;
        };
        if flat {
            item["name"] = json!(name);
            item["namespace"] = json!(space);
        } else if ns != space || name != string(&item["name"]) {
            return false;
        }
        if item.get("encrypted_function_args").is_none() {
            if flat {
                item["encrypted_function_args"] = json!([]);
            } else if let Ok(Value::Object(args)) = serde_json::from_str(string(&item["arguments"]))
            {
                let mut keys: Vec<_> = args
                    .iter()
                    .filter(|(_, v)| sealed(string(v)))
                    .map(|(k, _)| k)
                    .collect();
                keys.sort_unstable();
                item["encrypted_function_args"] = json!(keys);
                return true;
            }
        }
        flat
    }
}
pub(crate) fn sealed(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("gAAAAA") else {
        return false;
    };
    let data = rest.trim_end_matches('=');
    !data.is_empty()
        && rest.len() - data.len() <= 2
        && data
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

pub(super) fn reasoning(item: &mut Value, fallback: &str) -> bool {
    let parts = array(&item["content"]);
    if parts.is_empty() {
        return false;
    }
    let mut words: String = parts
        .iter()
        .filter(|v| v["type"] == "reasoning_text")
        .map(|v| string(&v["text"]))
        .collect();
    if words.is_empty() {
        words = crate::request::text(&item["summary"]);
    }
    let id = item["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback);
    *item = json!({"type":"reasoning","status":"completed","id":id,"summary":[{"type":"summary_text","text":words}]});
    true
}

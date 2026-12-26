//! Zen free-tier matching, OpenCode 2 URL rewriting, output cap, and Chat body
//! member ordering.
use crate::{Protocol, vendor::Vendor};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::fmt;

const CHAT_TOP_ORDER: &[&str] = &[
    "model",
    "messages",
    "tools",
    "stream",
    "stream_options",
    "max_completion_tokens",
];
const TOOL_ORDER: &[&str] = &["type", "function"];
const FUNCTION_ORDER: &[&str] = &["name", "description", "parameters", "strict"];
const DEFAULT_OUTPUT_LIMIT: u64 = 32_000;
const MAX_OUTPUT_LIMIT: u64 = 256_000;

/// Report whether `path` targets OpenCode Zen (excluding Go and custom paths).
pub fn is_zen_path(path: &str) -> bool {
    let mut segs = path.trim_matches('/').split('/').filter(|s| !s.is_empty());
    let Some(first) = segs.next() else {
        return false;
    };
    if first != "zen" && first != "inference" {
        return false;
    }
    !matches!(segs.next(), Some("go" | "custom"))
}

/// Report whether `model` is a Zen free model (`-free` suffix, known free ID, or
/// zero-cost catalog price supplied by the caller).
pub fn is_free_model(model: &str, zero_cost: bool) -> bool {
    model.ends_with("-free") || matches!(model, "big-pickle" | "grok-code") || zero_cost
}

/// OpenCode 2.4.4's output token cap for a model (32,000 default, capped at
/// 256,000).
pub fn output_limit(catalog_output: Option<u64>) -> u64 {
    catalog_output
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_OUTPUT_LIMIT)
        .min(MAX_OUTPUT_LIMIT)
}

/// Rewrite a Zen path (`/zen/...` or `/inference/...`) to OpenCode 2's
/// protocol-specific inference path. Returns `None` if the path is already in
/// v2 form, belongs to Go/custom/systemone, or is not a Zen path.
pub fn free_path(path: &str, proto: Protocol) -> Option<String> {
    let rest = path
        .strip_prefix("/zen")
        .or_else(|| path.strip_prefix("/inference"))?;
    if !rest.is_empty() && !rest.starts_with('/') {
        return None;
    }
    let under = |dir: &str| {
        rest == dir
            || rest
                .strip_prefix(dir)
                .is_some_and(|tail| tail.starts_with('/'))
    };
    if [
        "/go",
        "/openai",
        "/anthropic",
        "/google",
        "/systemone",
        "/custom",
    ]
    .into_iter()
    .any(under)
    {
        return None;
    }
    let next = match proto {
        Protocol::Chat | Protocol::Responses => format!("/inference/openai{rest}"),
        Protocol::Messages => format!("/inference/anthropic{rest}"),
        Protocol::Gemini => format!("/inference{rest}"),
    };
    (next != path).then_some(next)
}

/// Rewrite a full Zen URL to OpenCode 2's inference URL for `proto`. Any other
/// host, Go URL, or already-rewritten URL is returned unchanged.
pub fn free_url(raw: &str, proto: Protocol) -> String {
    let trimmed = raw.trim();
    let Some(scheme_end) = trimmed.find("://") else {
        return raw.to_owned();
    };
    if scheme_end == 0 {
        return raw.to_owned();
    }
    let after_scheme = &trimmed[scheme_end + 3..];
    let auth_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..auth_end];
    let host = extract_host(authority).to_ascii_lowercase();
    if Vendor::from_host(&host) != Vendor::OpenCode {
        return raw.to_owned();
    }
    let rest = &after_scheme[auth_end..];
    let path_end = rest.find(['?', '#']).unwrap_or(rest.len());
    let path = &rest[..path_end];
    let Some(next_path) = free_path(path, proto) else {
        return raw.to_owned();
    };
    format!(
        "{}{}{}{}",
        &trimmed[..scheme_end + 3],
        authority,
        next_path,
        &rest[path_end..]
    )
}

fn extract_host(authority: &str) -> &str {
    let hostport = authority
        .rsplit_once('@')
        .map_or(authority, |(_, right)| right);
    let host = if hostport.starts_with('[') {
        hostport.find(']').map_or(hostport, |end| &hostport[..=end])
    } else {
        hostport.split_once(':').map_or(hostport, |(left, _)| left)
    };
    host.trim_end_matches('.')
}

/// Rewrite a Chat JSON object into OpenCode 2.4.4's member order, setting
/// `max_completion_tokens` (capped by `out_limit`), removing `max_tokens` and
/// `prompt_cache_key`, and preserving raw JSON values without HTML escaping.
pub fn chat_body(body: &[u8], out_limit: u64) -> Vec<u8> {
    let Ok(OrderedObject(members)) = serde_json::from_slice::<OrderedObject<'_>>(body) else {
        return body.to_vec();
    };
    let mut limit = if out_limit == 0 {
        DEFAULT_OUTPUT_LIMIT
    } else {
        out_limit
    };
    let mut kept: Vec<(String, String)> = Vec::with_capacity(members.len() + 1);
    for (key, raw) in members {
        match key.as_str() {
            "max_tokens" | "max_completion_tokens" => {
                if let Ok(n) = raw.get().trim().parse::<u64>()
                    && n > 0
                    && n < limit
                {
                    limit = n;
                }
            }
            "prompt_cache_key" => {}
            "tools" => kept.push((key, reorder_tools(raw.get()))),
            _ => kept.push((key, raw.get().to_owned())),
        }
    }
    kept.push(("max_completion_tokens".to_owned(), limit.to_string()));
    write_object(&in_order(kept, CHAT_TOP_ORDER))
}

fn reorder_tools(raw: &str) -> String {
    let Ok(tools) = serde_json::from_str::<Vec<&RawValue>>(raw) else {
        return raw.to_owned();
    };
    let mut out = Vec::with_capacity(raw.len() + 16);
    out.push(b'[');
    for (idx, tool) in tools.into_iter().enumerate() {
        if idx > 0 {
            out.push(b',');
        }
        out.extend_from_slice(&reorder_tool(tool.get()));
    }
    out.push(b']');
    String::from_utf8(out).expect("valid UTF-8 JSON")
}

fn reorder_tool(raw: &str) -> Vec<u8> {
    let Ok(OrderedObject(members)) = serde_json::from_str::<OrderedObject<'_>>(raw) else {
        return raw.as_bytes().to_vec();
    };
    let items: Vec<(String, String)> = members
        .into_iter()
        .map(|(key, val)| {
            if key == "function"
                && let Ok(OrderedObject(fn_members)) =
                    serde_json::from_str::<OrderedObject<'_>>(val.get())
            {
                let owned = fn_members
                    .into_iter()
                    .map(|(k, v)| (k, v.get().to_owned()))
                    .collect();
                let encoded = String::from_utf8(write_object(&in_order(owned, FUNCTION_ORDER)))
                    .expect("valid UTF-8 JSON");
                (key, encoded)
            } else {
                (key, val.get().to_owned())
            }
        })
        .collect();
    write_object(&in_order(items, TOOL_ORDER))
}

fn in_order(members: Vec<(String, String)>, first: &[&str]) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(members.len());
    for &wanted in first {
        if let Some(item) = members.iter().find(|(k, _)| k == wanted) {
            out.push(item.clone());
        }
    }
    for item in members {
        if !first.contains(&item.0.as_str()) {
            out.push(item);
        }
    }
    out
}

fn write_object(members: &[(String, String)]) -> Vec<u8> {
    let cap = 2 + members
        .iter()
        .map(|(k, v)| k.len() + v.len() + 4)
        .sum::<usize>();
    let mut out = Vec::with_capacity(cap);
    out.push(b'{');
    for (idx, (key, raw)) in members.iter().enumerate() {
        if idx > 0 {
            out.push(b',');
        }
        let encoded_key = serde_json::to_string(key).expect("JSON key string");
        out.extend_from_slice(encoded_key.as_bytes());
        out.push(b':');
        out.extend_from_slice(raw.as_bytes());
    }
    out.push(b'}');
    out
}

struct OrderedObject<'a>(Vec<(String, &'a RawValue)>);

impl<'de: 'a, 'a> Deserialize<'de> for OrderedObject<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;

        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = OrderedObject<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some((k, v)) = map.next_entry::<String, &'de RawValue>()? {
                    entries.push((k, v));
                }
                Ok(OrderedObject(entries))
            }
        }

        deserializer.deserialize_map(ObjectVisitor)
    }
}

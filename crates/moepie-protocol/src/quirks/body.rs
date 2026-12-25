//! Outbound policy. Edit only protocol-owned fields. Opaque arguments and
//! unchanged top-level values keep their original JSON token spelling.
use super::vendor::{Rules, Vendor};
use crate::{Protocol, array, messages::Fields, string, wire};
use serde_json::{Value, json, value::RawValue};
use std::collections::BTreeMap;

#[derive(Default, Clone, Copy)]
pub struct Options {
    /// A known limit, never an inferred limit from the model name.
    pub output: Option<u64>,
    pub pin_upstream: bool,
    pub translated: bool,
    /// Pass the same account and verified access as `Target::for_vendor`.
    pub account: super::codex::Account,
    pub access: super::codex::Access,
}

#[derive(Clone, Copy)]
enum Action {
    Drop(&'static [&'static str]),
    CompletionTokens,
    LegacyTokens,
    LockedSampling,
}
use Action::*;
use Protocol::*;
use Vendor::{Ark, Azure, Bedrock, Cline, DeepSeek, Kimi, Local, Mantle, Mistral, OpenAi, Other};
const ACTIONS: &[(Vendor, Protocol, Action)] = &[
    (DeepSeek, Chat, LegacyTokens),
    (Azure, Chat, CompletionTokens),
    (OpenAi, Chat, CompletionTokens),
    (Bedrock, Chat, CompletionTokens),
    (Mantle, Chat, CompletionTokens),
    (Azure, Chat, Drop(&["thinking", "enable_thinking"])),
    (OpenAi, Chat, Drop(&["thinking", "enable_thinking"])),
    (Bedrock, Messages, Drop(&["metadata"])),
    (Mantle, Messages, Drop(&["metadata"])),
    (Kimi, Chat, LockedSampling),
    (Kimi, Messages, LockedSampling),
    (Kimi, Responses, LockedSampling),
    (Ark, Chat, LockedSampling),
    (Ark, Messages, LockedSampling),
    (Ark, Responses, LockedSampling),
];

pub(super) fn remove(v: &mut Value, keys: &[&str]) {
    if let Some(m) = v.as_object_mut() {
        for k in keys {
            m.remove(*k);
        }
    }
}
fn rename(v: &mut Value, from: &str, to: &str) {
    if let Some(m) = v.as_object_mut()
        && let Some(n) = m.remove(from)
    {
        m.entry(to).or_insert(n);
    }
}
fn locked(model: &str) -> bool {
    let m = model
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if m.starts_with("kimi-for-coding") {
        return true;
    }
    let Some(v) = m.strip_prefix("kimi-k").or_else(|| m.strip_prefix('k')) else {
        return false;
    };
    let number = |s: &str| {
        s.split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse::<u32>()
            .ok()
    };
    match number(v) {
        Some(2) => v
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .strip_prefix('.')
            .and_then(number)
            .is_some_and(|n| n >= 5),
        Some(n) => n >= 3,
        _ => false,
    }
}
fn bound(v: &mut Value, wire: Protocol, limit: u64, fill: bool) {
    let keys: &[&str] = match wire {
        Chat => &["max_tokens", "max_completion_tokens"],
        Responses => &["max_output_tokens"],
        Messages => &["max_tokens"],
        Gemini => &["maxOutputTokens"],
    };
    let v = if wire == Gemini {
        if !v["generationConfig"].is_object() && (!fill || !v["generationConfig"].is_null()) {
            return;
        }
        &mut v["generationConfig"]
    } else {
        v
    };
    if fill && keys.iter().all(|k| v.get(k).is_none()) {
        v[keys[0]] = limit.into();
    }
    for k in keys {
        if v[k].as_u64().is_some_and(|n| n > limit) {
            v[*k] = limit.into();
            if wire == Messages
                && v["thinking"]["type"] == "enabled"
                && v["thinking"]["budget_tokens"]
                    .as_u64()
                    .is_some_and(|b| b >= limit)
            {
                if limit > 1024 {
                    v["thinking"]["budget_tokens"] = (limit - 1).into();
                } else {
                    v["thinking"] = json!({"type":"disabled"});
                }
            }
        }
    }
}

impl Rules<'_> {
    pub fn body(self, wire: Protocol, body: Vec<u8>, options: Options) -> Vec<u8> {
        let body = if wire == Responses {
            super::history::response_fields(self, body, options)
        } else {
            body
        };
        let body = super::schema::apply(self, wire, body);
        let cap = options.output.filter(|n| *n > 0);
        let specific = match wire {
            Chat => {
                self.deepseek()
                    || matches!(self.vendor, Mistral | Kimi)
                    || self.vendor == Cline && options.pin_upstream
                    || self.collect_chat()
            }
            Responses => {
                !matches!(self.vendor, Other | Local)
                    || self.deepseek()
                    || memchr::memmem::find(&body, b"original").is_some()
            }
            Messages => true,
            Gemini => false,
        };
        let actions = ACTIONS
            .iter()
            .filter(|(v, w, _)| *v == self.vendor && *w == wire);
        if !specific && cap.is_none() && actions.clone().next().is_none() {
            return body;
        }
        let Ok(mut v) = wire::parse(&body, wire) else {
            return body;
        };
        if !v.is_object() {
            return body;
        }
        let old = v.clone();
        for (_, _, action) in actions {
            match action {
                Drop(keys) => remove(&mut v, keys),
                LegacyTokens if v.get("max_tokens").is_none() => {
                    rename(&mut v, "max_completion_tokens", "max_tokens")
                }
                CompletionTokens => rename(&mut v, "max_tokens", "max_completion_tokens"),
                LockedSampling if locked(self.model) => remove(&mut v, &["temperature", "top_p"]),
                _ => (),
            }
        }
        if specific {
            match wire {
                Chat => {
                    super::history::chat(self, &mut v);
                    if self.collect_chat() && v["stream"] != true {
                        v["stream"] = true.into();
                        v["stream_options"] = json!({"include_usage":true});
                    }
                    if self.vendor == Cline && options.pin_upstream {
                        pin(self.model, &mut v);
                    }
                }
                Responses => super::history::responses(self, &mut v),
                Messages => super::messages::apply(self, &mut v),
                Gemini => (),
            }
        }
        if let Some(n) = cap {
            bound(
                &mut v,
                wire,
                n,
                self.vendor == DeepSeek || options.translated && wire != Gemini,
            );
        }
        if old == v {
            return body;
        }
        merge(&body, wire, &old, &v).unwrap_or(body)
    }
}

fn merge(body: &[u8], wire: Protocol, old: &Value, v: &Value) -> Option<Vec<u8>> {
    let fields: Fields = serde_json::from_slice(body).ok()?;
    let mut result = BTreeMap::<&str, &RawValue>::new();
    let mut changed = BTreeMap::new();
    for (key, item) in v.as_object()? {
        if old.get(key) == Some(item) {
            result.insert(key, *fields.get(key)?);
        } else {
            changed.insert(key.clone(), item);
        }
    }
    let delta = serde_json::to_vec(&changed).ok()?;
    let delta = if wire == Messages && changed.contains_key("messages") {
        wire::messages(&serde_json::from_slice(&delta).ok()?)?
    } else {
        delta
    };
    let changes: Fields = serde_json::from_slice(&delta).ok()?;
    for (k, raw) in &changes {
        result.insert(k, raw);
    }
    serde_json::to_vec(&result).ok()
}

fn pin(model: &str, v: &mut Value) {
    if model.starts_with("cline-free/")
        || v.get("provider").is_some()
        || v.get("providerOptions").is_some()
    {
        return;
    }
    let name = model
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let maker = if name == "glm-5.3-flash" {
        v["provider"] = json!({"only":["z-ai"]});
        return;
    } else if name.starts_with("glm") {
        "zai"
    } else if name.starts_with("deepseek") {
        "deepseek"
    } else {
        return;
    };
    let mut gateway = json!({"only":[maker]});
    if model
        .to_ascii_lowercase()
        .starts_with("cline-pass/deepseek")
    {
        let images = array(&v["messages"])
            .iter()
            .flat_map(|m| array(&m["content"]))
            .any(|b| matches!(string(&b["type"]), "image" | "image_url" | "input_image"));
        gateway["has"] = if images {
            json!(["vision", "implicit-caching"])
        } else {
            json!(["implicit-caching"])
        };
    }
    v["providerOptions"] = json!({"gateway":gateway});
}

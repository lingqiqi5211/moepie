use super::{
    body::remove,
    history,
    vendor::{Rules, Vendor},
};
use crate::{anthropic_model, array, request, string};
use serde_json::{Value, json};
use std::collections::HashSet;

fn effort(v: &Value) -> &str {
    std::iter::once(v)
        .chain(array(&v["messages"]).iter().rev())
        .map(|m| string(&m["output_config"]["effort"]))
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}
fn set_effort(v: &mut Value, e: &str) {
    if !e.is_empty() && (v["output_config"].is_null() || v["output_config"].is_object()) {
        v["output_config"]["effort"] = e.into();
    }
}
fn room(v: &mut Value) {
    if let Some(n @ 1..=2047) = v["max_tokens"].as_u64() {
        v["max_tokens"] = (n + 2048).into();
    }
}

fn output_effort(model: &str) -> bool {
    ["glm-5.2", "glm-5.3", "minimax-m3.1-flash"]
        .iter()
        .any(|&m| {
            model
                .split_once(m)
                .is_some_and(|(_, s)| s.is_empty() || s.starts_with(['-', '.', ':', '/', '[']))
        })
}

impl Rules<'_> {
    // Keep the requested level even when the client's token cap reduced the
    // budget. Deriving it from the fitted budget would change max to medium.
    pub(crate) fn translated_level(self, out: &mut Value, level: Option<&str>) {
        if let Some(level) = level
            && out["thinking"]["type"] == "enabled"
            && (self.vendor == Vendor::DeepSeek || output_effort(&self.model.to_ascii_lowercase()))
        {
            set_effort(out, level);
        }
    }
}

fn generation(r: Rules<'_>, v: &mut Value) {
    let model = r.model.to_ascii_lowercase();
    let version = request::version(&model);
    let family = model
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|s| matches!(*s, "sonnet" | "opus" | "haiku" | "fable" | "mythos"))
        .unwrap_or_default();
    let profile = (family, version);
    if matches!(
        profile,
        ("fable" | "mythos", (5, _))
            | ("opus", (4, 7..))
            | ("opus" | "sonnet", (5, 0 | 5))
            | ("haiku", (5, 5))
    ) {
        remove(v, &["temperature", "top_p", "top_k"]);
    }
    let level = effort(v).to_owned();
    let budget = match v["thinking"]["budget_tokens"].as_u64().unwrap_or_default() {
        0 => "",
        1..=4096 => "low",
        4097..=12000 => "medium",
        12001..=24000 => "high",
        _ => "xhigh",
    };
    let kind = string(&v["thinking"]["type"]).to_owned();
    if kind == "enabled" && version >= (4, 6) {
        let display = v["thinking"]
            .get("display")
            .cloned()
            .unwrap_or_else(|| "summarized".into());
        v["thinking"] = json!({"type":"adaptive","display":display});
        if level.is_empty() {
            set_effort(v, if budget == "xhigh" { "max" } else { budget });
        }
    }
    if !model.is_empty()
        && !model.contains("claude")
        && version == (0, 0)
        && let Some(th) = v.get_mut("thinking")
    {
        remove(th, &["display"]);
    }
    if matches!(kind.as_str(), "enabled" | "adaptive") {
        let e = if level.is_empty() { budget } else { &level };
        if r.vendor == Vendor::DeepSeek {
            set_effort(
                v,
                match e {
                    "minimal" | "low" | "none" => "low",
                    "medium" | "high" => "high",
                    "max" | "xhigh" | "ultra" => "max",
                    _ => "",
                },
            );
        } else if output_effort(&model) {
            // The bundled GLM-5.2 profile starts at high, GLM-5.3 adds low.
            let level = match e {
                "minimal" | "low" if model.contains("glm-5.2") => "high",
                "medium" if model.contains("glm-5.") => "high",
                "xhigh" if model.contains("glm-5.") => "max",
                _ => e,
            };
            set_effort(v, level);
        }
    }
    if !matches!(kind.as_str(), "disabled" | "between_tools") {
        return;
    }
    let above = matches!(level.as_str(), "max" | "xhigh");
    match profile {
        ("fable" | "mythos", (5, _)) | ("opus", (5, 5)) => {
            remove(v, &["thinking"]);
            room(v);
            if level.is_empty() {
                set_effort(v, "low");
            }
        }
        ("sonnet", (5, 5)) | ("opus", (5, 0)) | ("haiku", (5, 5)) => {
            v["thinking"] = json!({"type":if family=="sonnet"{"between_tools"}else{"disabled"}});
            if above {
                set_effort(v, "high");
            }
        }
        ("opus" | "sonnet" | "haiku", (1..=4, _) | (5, 0)) if kind == "between_tools" => {
            v["thinking"] = json!({"type":"disabled"})
        }
        _ => (),
    }
}

fn deferred(v: &mut Value) {
    let mut names: HashSet<String> = array(&v["tools"])
        .iter()
        .map(|t| string(&t["name"]).into())
        .collect();
    let mut tools = Vec::new();
    let Some(messages) = v.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    messages.retain_mut(|m| {
        let Some(parts) = m.get_mut("content").and_then(Value::as_array_mut) else {
            return true;
        };
        let len = parts.len();
        parts.retain_mut(|p| {
            if p["type"] == "tool_addition"
                && p["tool"]["type"] == "tool_definition"
                && let Some(s) = p["tool"]["definition"]["name"].as_str()
                && !s.is_empty()
                && names.insert(s.into())
            {
                tools.push(p["tool"]["definition"].take());
            }
            !matches!(
                string(&p["type"]),
                "tool_addition" | "tool_removal" | "tool_reference"
            )
        });
        len == 0 || !parts.is_empty()
    });
    if !tools.is_empty() {
        if let Some(existing) = v.get_mut("tools").and_then(Value::as_array_mut) {
            existing.extend(tools);
        } else {
            v["tools"] = Value::Array(tools);
        }
    }
}

fn fold(v: &mut Value) {
    let Some(messages) = v.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let mut system = Vec::new();
    messages.retain_mut(|m| {
        if m["role"] == "system" {
            system.push(m["content"].take());
            false
        } else {
            true
        }
    });
    if system.is_empty() {
        return;
    }
    let mut blocks = Vec::new();
    for item in std::iter::once(v["system"].take()).chain(system) {
        match item {
            Value::String(s) if !s.is_empty() => blocks.push(json!({"type":"text","text":s})),
            Value::Array(a) => blocks.extend(a),
            _ => (),
        }
    }
    if blocks.is_empty() {
        remove(v, &["system"]);
    } else {
        v["system"] = Value::Array(blocks);
    }
}

pub(super) fn billing(s: &str) -> &str {
    let Some(mut rest) = s.strip_prefix("x-anthropic-billing-header:") else {
        return s;
    };
    rest = rest.trim_start();
    while let Some((kv, tail)) = rest.split_once(';')
        && let Some((k, v)) = kv.split_once('=')
        && !k.is_empty()
        && k.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_')
        && !v.contains(char::is_whitespace)
    {
        rest = tail.trim_start();
    }
    rest
}
fn clean_system(v: &mut Value) {
    match v.get_mut("system") {
        Some(Value::String(s)) => *s = billing(s).into(),
        Some(Value::Array(a)) => {
            let mut first = true;
            a.retain_mut(|b| {
                let head = std::mem::take(&mut first);
                if b["type"] == "text"
                    && let Some(s) = b["text"].as_str()
                {
                    let rest = billing(s);
                    if s != rest {
                        if rest.is_empty() {
                            return false;
                        }
                        if head {
                            b["text"] = rest.into();
                        }
                    }
                }
                true
            });
            if a.is_empty() {
                remove(v, &["system"]);
            }
        }
        _ => (),
    }
}

pub(super) fn classifier(system: &str) -> bool {
    system.contains("<block>") || system.contains("<severity>")
}
pub(super) fn apply(r: Rules<'_>, v: &mut Value) {
    if matches!(r.vendor, Vendor::Bedrock | Vendor::Mantle)
        && let Some(lines) = v["anthropic_beta"].as_array()
        && lines.iter().all(Value::is_string)
    {
        let b = r.betas(lines.iter().filter_map(Value::as_str), false);
        if b.is_empty() {
            remove(v, &["anthropic_beta"]);
        } else {
            v["anthropic_beta"] = json!(b);
        }
    }
    if !r.reviewed() {
        remove(v, &["safeguards"]);
    }
    if !anthropic_model(r.model) {
        clean_system(v);
        if r.deepseek() && r.vendor != Vendor::Anthropic {
            history::messages(v);
        }
        if array(&v["tools"]).is_empty()
            && classifier(&request::text(&v["system"]))
            && array(&v["messages"]).iter().any(|m| {
                m["role"] == "user"
                    && (request::text(&m["content"])
                        .trim_start()
                        .starts_with("<transcript>")
                        || array(&m["content"])
                            .iter()
                            .any(|p| string(&p["text"]).trim_start().starts_with("<transcript>")))
            })
        {
            room(v);
        }
    }
    if r.vendor == Vendor::Xai {
        fold(v);
    }
    if r.vendor == Vendor::Kimi || r.vendor == Vendor::OpenCode && r.deepseek() {
        deferred(v);
    }
    generation(r, v);
}

//! Request and reply compatibility for OpenCode Zen's free models.
mod events;
mod prompt;
mod session;
mod shell;
mod tools;
mod wire;

pub use events::Events;

pub use prompt::{
    DEFAULT_TEMP_DIR, DEFAULT_WORKING_DIR, Date, Environment, RequestContext, apply_prompt,
    has_environment, has_prompt, prompt, safe_path,
};
pub use session::{SESSION_KEEP, SessionTable, format_trace, is_real_session, new_id};
pub use tools::{
    CORE_TOOLS, Plan, STUB_DESCRIPTION, rewrite_tools, spaced, tool_schema, wire_name,
};
pub use wire::{chat_body, free_path, free_url, is_free_model, is_zen_path, output_limit};

use crate::{
    chat::tidy::Slots,
    ir::Tool,
    reply::{Error, LIMIT},
    string,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const NOTE: &str = "(The model asked for a tool this session doesn't have.)";

enum Binding<'a> {
    Alias(&'a str),
    Shell(&'a str, shell::Schema),
    Missing,
}

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    args: String,
}

/// One instance per choice. The call table shares the Chat codec's index and ID
/// rules. Charge even empty fragments to the retained generation budget.
#[derive(Default)]
pub struct Reply<'a> {
    bindings: HashMap<&'a str, Binding<'a>>,
    slots: Slots,
    calls: Vec<Call>,
    retained: usize,
    said: bool,
}

impl<'a> Reply<'a> {
    /// Each pair records a wire name and its client name (None for an
    /// unavailable tool). A binding may never shadow a real client tool.
    pub fn new(tools: &'a [Tool], names: &[(&'a str, Option<&'a str>)]) -> Option<Self> {
        let mut declared = HashMap::new();
        for t in tools {
            if declared.insert(t.name.as_str(), t).is_some() {
                return None;
            }
        }
        let mut seen = HashSet::new();
        let mut reply = Self::default();
        for &(wire, own) in names {
            if wire.is_empty() || (declared.contains_key(wire) && own != Some(wire)) {
                return None;
            }
            let binding = match own {
                None => Binding::Missing,
                Some(name) => {
                    let tool = declared.get(name)?;
                    if name.is_empty() || !seen.insert(name) {
                        return None;
                    }
                    if wire == "shell" && name.eq_ignore_ascii_case("bash") {
                        Binding::Shell(name, shell::Schema::read(tool.schema.as_ref()?)?)
                    } else {
                        Binding::Alias(name)
                    }
                }
            };
            if reply.bindings.insert(wire, binding).is_some() {
                return None;
            }
        }
        Some(reply)
    }

    /// Leave text, reasoning and unrelated fields ready for immediate delivery.
    /// The wire may split either string across multiple tool deltas.
    pub fn push(&mut self, delta: &mut Value) -> Result<(), Error> {
        self.said |= !string(&delta["content"]).is_empty();
        let Some(fragment) = delta.as_object_mut().and_then(|m| m.remove("tool_calls")) else {
            return Ok(());
        };
        for (pos, part) in crate::array(&fragment).iter().enumerate() {
            let id = string(&part["id"]);
            let function = &part["function"];
            let name = string(&function["name"]);
            let args = &function["arguments"];
            let raw;
            let args = if args.is_object() {
                raw = args.to_string();
                &raw
            } else {
                string(args)
            };
            self.retained += 256 + id.len() + name.len() + args.len();
            if self.retained > LIMIT {
                return Err(Error::Limit);
            }
            let (index, first, _) = self.slots.locate(part, pos);
            if first {
                self.calls.push(Call::default());
            }
            let call = &mut self.calls[index];
            if call.id.is_empty() {
                call.id.push_str(id);
            }
            call.name.push_str(name);
            call.args.push_str(args);
        }
        Ok(())
    }

    /// Return the last choice fragment. Pass None on interruption to release
    /// the prefix without a completion marker or a synthetic answer.
    pub fn finish(self, mut reason: Option<&str>) -> Value {
        let mut calls = Vec::new();
        let mut missing = false;
        for call in self.calls {
            let (name, args) = match self.bindings.get(call.name.as_str()) {
                Some(Binding::Missing) => {
                    missing = true;
                    continue;
                }
                Some(Binding::Shell(own, schema)) => (*own, schema.restore(call.args)),
                Some(Binding::Alias(own)) => (*own, call.args),
                None => (call.name.as_str(), call.args),
            };
            calls.push(json!({"index":calls.len(),"id":call.id,"type":"function",
                "function":{"name":name,"arguments":args}}));
        }
        let mut delta = json!({});
        if !calls.is_empty() {
            delta["tool_calls"] = Value::Array(calls);
        } else if missing && reason.is_some() {
            if reason == Some("tool_calls") {
                reason = Some("stop");
            }
            if !self.said {
                delta["content"] = NOTE.into();
            }
        }
        json!({"delta":delta,"finish_reason":reason})
    }
}

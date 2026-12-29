//! Reconcile a tool sent by this run's MCP server before the terminal
//! transcript was written. A late row can add usage but cannot send it again.
use super::{reply::Reply, tool_channel::ToolChannel};
use serde_json::{Value, json};
use std::{collections::HashMap, io};

const USAGE: [&str; 4] = [
    "input_tokens",
    "output_tokens",
    "cache_read_input_tokens",
    "cache_creation_input_tokens",
];

#[derive(Default)]
pub(super) struct EarlyTools {
    offered: HashMap<String, Offered>,
    late: HashMap<String, Option<[Option<u64>; USAGE.len()]>>,
}

struct Offered {
    name: String,
    input: Value,
    message: Option<String>,
}

impl EarlyTools {
    pub(super) fn offer(&mut self, id: String, name: String, input: Value) -> io::Result<()> {
        if self
            .offered
            .insert(
                id,
                Offered {
                    name,
                    input,
                    message: None,
                },
            )
            .is_some()
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    pub(super) fn reconcile(
        &mut self,
        channel: &ToolChannel,
        reply: &mut Reply,
        message: &mut Value,
    ) -> io::Result<bool> {
        if self.offered.is_empty() {
            return Ok(false);
        }
        let id = message["id"].as_str().ok_or(io::ErrorKind::InvalidData)?;
        let mut reported = false;
        for block in message["content"].as_array().into_iter().flatten() {
            if block["type"] != "tool_use" {
                continue;
            }
            if let Some(offered) = block["id"].as_str().and_then(|id| self.offered.get_mut(id)) {
                if block["name"].as_str().and_then(|alias| channel.name(alias))
                    != Some(&offered.name)
                    || block["input"] != offered.input
                    || offered
                        .message
                        .as_deref()
                        .is_some_and(|previous| previous != id)
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                offered.message.get_or_insert_with(|| id.to_owned());
                reported = true;
            }
        }
        if reported || self.late.contains_key(id) {
            let usage = self
                .late
                .entry(id.to_owned())
                .or_insert(Some([None; USAGE.len()]));
            if let Some(usage) = usage {
                for (key, count) in USAGE.iter().zip(usage) {
                    if let Some(value) = message["usage"][*key].as_u64() {
                        *count = Some(value);
                    }
                }
            }
            reply.forget_message(id);
            return Ok(true);
        }
        self.add_usage(message);
        Ok(false)
    }

    pub(super) fn add_usage(&self, message: &mut Value) {
        for (index, key) in USAGE.iter().enumerate() {
            let counts = self
                .late
                .values()
                .flatten()
                .filter_map(|usage| usage[index]);
            let mut counts = counts.peekable();
            if counts.peek().is_some() {
                if !message["usage"].is_object() {
                    message["usage"] = json!({});
                }
                let starting = message["usage"][key].as_u64().unwrap_or_default();
                message["usage"][key] = counts.fold(starting, u64::saturating_add).into();
            }
        }
    }

    pub(super) fn sent(&mut self) {
        self.late.values_mut().for_each(|usage| *usage = None);
    }
}

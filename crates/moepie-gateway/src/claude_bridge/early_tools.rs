//! Reconcile a tool sent by this run's MCP server before the terminal
//! transcript was written. A late row can add usage but cannot send it again.
use super::{records::Counters, tool_channel::ToolChannel};
use serde_json::Value;
use std::{collections::HashMap, io};

#[derive(Default)]
pub(super) struct EarlyTools {
    offered: HashMap<String, Offered>,
    late: HashMap<String, Report>,
    partial: HashMap<String, Counters>,
}

struct Report {
    observed: Counters,
    sent: Counters,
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

    pub(super) fn has_offers(&self) -> bool {
        !self.offered.is_empty()
    }

    // At most one unfinished message can be discarded per parked callback.
    // Keep only its counters until a matching tool block identifies it.
    pub(super) fn retain_usage(&mut self, message: &Value) {
        let Some(id) = message["id"].as_str() else {
            return;
        };
        if let Some(report) = self.late.get_mut(id) {
            report.observed.observe(&message["usage"]);
        } else if message["usage"].is_object() {
            self.partial
                .entry(id.to_owned())
                .or_default()
                .observe(&message["usage"]);
        }
    }

    pub(super) fn reconcile<'a>(
        &mut self,
        channel: &ToolChannel,
        message: &'a Value,
    ) -> io::Result<Option<&'a str>> {
        if self.offered.is_empty() || message["model"] == "<synthetic>" {
            return Ok(None);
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
            let report = self.late.entry(id.to_owned()).or_insert_with(|| Report {
                observed: self.partial.remove(id).unwrap_or_default(),
                sent: Counters::default(),
            });
            report.observed.observe(&message["usage"]);
            return Ok(Some(id));
        }
        Ok(None)
    }

    // A written call and its correction share one downstream response. Keep
    // late reports separate from both messages until encoding that response.
    pub(super) fn add_usage(&self, message: &mut Value) {
        for report in self.late.values() {
            if report.observed != report.sent {
                report.observed.add_since(&report.sent, message);
            }
        }
    }

    pub(super) fn sent(&mut self) {
        for report in self.late.values_mut() {
            report.sent = report.observed;
        }
    }
}

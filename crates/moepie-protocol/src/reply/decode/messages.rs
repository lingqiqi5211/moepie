use super::{Decoder, Error, Event, Protocol, Stop, Value, index, string};
use crate::{ir::Opaque, reply::kind::*};

#[derive(Default)]
pub(super) struct State {
    pub stopped: bool,
    inline: std::collections::HashSet<u64>,
}

fn opaque(data: String) -> Opaque {
    Opaque {
        issuer: "anthropic".into(),
        data,
    }
}

impl Decoder {
    fn message_usage(&mut self, v: &Value, out: &mut Vec<Event>) {
        if !v.is_object() {
            return;
        }
        out.push(Event::Usage(self.counters.observe(Protocol::Messages, v)));
    }

    fn message_reason(&mut self, reason: &str, out: &mut Vec<Event>) {
        if reason.is_empty() {
            return;
        }
        self.messages.stopped = true;
        let reason = Stop::reason(Protocol::Messages, reason, !self.calls.is_empty());
        out.push(Event::Stop(reason));
    }

    fn message_block(&mut self, slot: u64, b: &Value, out: &mut Vec<Event>) -> Result<(), Error> {
        self.by_index.remove(&slot);
        self.messages.inline.remove(&slot);
        if self.client == Protocol::Gemini {
            self.message_media(b, out)?;
        }
        match string(&b["type"]) {
            "image" | "web_search_tool_result" => self.answered = true,
            "text" => out.push(Event::Text(string(&b["text"]).into())),
            "thinking" => {
                out.push(Event::ThinkingStart);
                out.push(Event::Thinking(string(&b["thinking"]).into()));
                if let Some(s) = b["signature"].as_str().filter(|s| !s.is_empty()) {
                    out.push(Event::Signature(opaque(s.into())));
                }
            }
            "redacted_thinking" => out.push(Event::Redacted(opaque(b.to_string()))),
            "tool_use" => {
                let id = string(&b["id"]);
                let i = self.open(
                    slot,
                    super::ToolCall {
                        key: id,
                        id,
                        name: string(&b["name"]),
                    },
                    out,
                )?;
                if let Some(input) = b["input"]
                    .as_str()
                    .filter(|s| !s.trim_matches(['{', '}']).trim().is_empty())
                {
                    Self::arguments(i, input, out);
                    // Ignore a relay's duplicate deltas but count this block
                    // as open when another fragment has no index.
                    self.messages.inline.insert(slot);
                }
            }
            _ => (),
        }
        Ok(())
    }

    pub(super) fn messages(&mut self, v: &Value, out: &mut Vec<Event>) -> Result<(), Error> {
        let slot = index(&v["index"]).unwrap_or_default();
        let kind = string(&v["type"]);
        let delta = &v["delta"];
        if !matches!(
            kind,
            MESSAGE_START | BLOCK_START | BLOCK_DELTA | BLOCK_STOP | MESSAGE_DELTA | MESSAGE_STOP
        ) {
            return Ok(());
        }
        self.start(&v["message"], out);
        match kind {
            MESSAGE_START => self.message_usage(&v["message"]["usage"], out),
            BLOCK_START => self.message_block(slot, &v["content_block"], out)?,
            BLOCK_DELTA => match string(&delta["type"]) {
                "text_delta" => out.push(Event::Text(string(&delta["text"]).into())),
                "thinking_delta" => out.push(Event::Thinking(string(&delta["thinking"]).into())),
                "signature_delta" => {
                    out.push(Event::Signature(opaque(string(&delta["signature"]).into())))
                }
                "input_json_delta" => {
                    let slot = match v.get("index") {
                        Some(n) => index(n),
                        None if self.by_index.len() == 1 => self.by_index.keys().next().copied(),
                        None => None,
                    };
                    if let Some(slot) = slot
                        && !self.messages.inline.contains(&slot)
                        && let Some(&i) = self.by_index.get(&slot)
                    {
                        Self::arguments(i, string(&delta["partial_json"]), out);
                    }
                }
                _ => (),
            },
            BLOCK_STOP => {
                if let Some(i) = index(&v["index"]) {
                    self.by_index.remove(&i);
                    self.messages.inline.remove(&i);
                }
            }
            MESSAGE_DELTA => {
                let reason = delta["stop_reason"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| string(&v["stop_reason"]));
                self.message_reason(reason, out);
                self.message_usage(&v["usage"], out);
            }
            MESSAGE_STOP => {
                if !self.messages.stopped {
                    self.message_reason("end_turn", out);
                }
                out.push(Event::Complete);
            }
            _ => (),
        }
        Ok(())
    }

    pub(super) fn message_body(&mut self, v: &Value, out: &mut Vec<Event>) -> Result<(), Error> {
        self.start(v, out);
        for (i, b) in v["content"]
            .as_array()
            .ok_or(Error::Invalid)?
            .iter()
            .enumerate()
        {
            self.message_block(i as u64, b, out)?;
        }
        self.message_usage(&v["usage"], out);
        self.message_reason(v["stop_reason"].as_str().unwrap_or("end_turn"), out);
        out.push(Event::Complete);
        Ok(())
    }
}

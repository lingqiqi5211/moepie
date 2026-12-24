//! Messages serializes parallel tool calls as consecutive blocks. Stream the
//! first call immediately, keeping later arguments in their own indexed item.
use super::{Encoder, Error, Item, Kind, Protocol, Stop, usage};
use crate::{
    messages::{call_id, seal},
    reply::{
        kind::*,
        messages::{self, send},
    },
};
use serde_json::{Value, json};

impl Item {
    pub(super) fn sealed(&self) -> Option<String> {
        if let Some(block) = &self.redacted {
            return Some(seal(block));
        }
        if self.signature.is_empty() {
            return None;
        }
        let block = format!(
            r#"{{"type":"thinking","thinking":{},"signature":{}}}"#,
            json!(self.text),
            json!(self.signature)
        );
        Some(seal(&block))
    }

    fn block(&self, done: bool) -> Result<Value, Error> {
        let s = if done { self.text.as_str() } else { "" };
        Ok(match &self.kind {
            Kind::Extra(v) => v.clone(),
            Kind::Thinking => json!({"type":"thinking","thinking":s,"signature":""}),
            Kind::Text => json!({"type":"text","text":s}),
            Kind::Call { id, name, .. } => {
                let input = if s.trim().is_empty() {
                    json!({})
                } else {
                    Value::String(s.into())
                };
                json!({"type":"tool_use","id":call_id(id),"name":name,"input":input})
            }
        })
    }

    fn start(&self, out: &mut Vec<u8>, index: usize) {
        let block = self.block(false).expect("empty block");
        send(
            out,
            BLOCK_START,
            json!({"index":index,"content_block":block}),
        );
    }

    pub(super) fn delta(&self, out: &mut Vec<u8>, index: usize, s: &str) {
        let delta = match self.kind {
            Kind::Extra(_) => return,
            Kind::Thinking => json!({"type":"thinking_delta","thinking":s}),
            Kind::Text => json!({"type":"text_delta","text":s}),
            Kind::Call { .. } => json!({"type":"input_json_delta","partial_json":s}),
        };
        send(out, BLOCK_DELTA, json!({"index":index,"delta":delta}));
    }
}

impl Encoder {
    fn message(&self) -> Value {
        json!({"id":self.id,"type":"message","role":"assistant","content":[],"model":self.model,
            "stop_reason":null,"stop_sequence":null,"usage":usage::write(self.usage,Protocol::Messages)})
    }

    pub(super) fn start_message(&mut self, out: &mut Vec<u8>, id: &str) {
        if !id.is_empty() && id.len() <= 256 {
            self.id = id.strip_prefix("chatcmpl-").unwrap_or(id).into();
        }
        if !self.id.starts_with("msg_") {
            self.id.insert_str(0, "msg_");
        }
        if self.stream {
            let mut start = self.message();
            start["usage"]["output_tokens"] = 0.into();
            send(out, MESSAGE_START, json!({"message":start}));
        }
    }

    pub(super) fn open_block(&mut self, out: &mut Vec<u8>) {
        if self.items.len() == 1 {
            self.items[0].start(out, 0);
        } else {
            self.advance_blocks(out, None);
        }
    }

    // Messages has one active block. Text or another tool may arrive in
    // the middle of its arguments. Release the queued blocks as soon as
    // the current object closes, even if the upstream stays open.
    pub(super) fn advance_blocks(&mut self, out: &mut Vec<u8>, finished: Option<bool>) {
        while let Some(item) = self.items.get(self.block) {
            let call = matches!(item.kind, Kind::Call { .. });
            if finished.is_none()
                && (self.block + 1 == self.items.len() || (call && !self.arguments.closed()))
            {
                break;
            }
            if finished == Some(true) && call && item.text.is_empty() {
                item.delta(out, self.block, "{}");
            }
            send(out, BLOCK_STOP, json!({"index":self.block}));
            self.block += 1;
            self.arguments = Default::default();
            if let Some(next) = self.items.get(self.block) {
                next.start(out, self.block);
                if !next.text.is_empty() {
                    next.delta(out, self.block, &next.text);
                    if matches!(next.kind, Kind::Call { .. }) {
                        self.arguments.push(&next.text);
                    }
                }
            }
        }
    }

    pub(super) fn fail_message(&mut self, out: &mut Vec<u8>, detail: &Value) {
        self.advance_blocks(out, Some(false));
        messages::failure(out, detail);
    }

    pub(super) fn finish_message(&mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        let stop = match self.stop {
            Stop::Limit => "max_tokens",
            Stop::Filter => "refusal",
            Stop::Tools => "tool_use",
            Stop::End if !self.calls.is_empty() => "tool_use",
            Stop::End => "end_turn",
        };
        if self.stream {
            self.advance_blocks(out, Some(true));
            send(
                out,
                MESSAGE_DELTA,
                json!({"delta":{"stop_reason":stop,"stop_sequence":null},"usage":usage::write(self.usage,Protocol::Messages)}),
            );
            send(out, MESSAGE_STOP, json!({}));
        } else {
            let mut body = self.message();
            body["stop_reason"] = stop.into();
            body["content"] = Value::Array(
                self.items
                    .iter()
                    .map(|item| item.block(true))
                    .collect::<Result<_, _>>()?,
            );
            out.extend(crate::wire::messages(&body).ok_or(Error::Invalid)?);
        }
        Ok(())
    }
}

use super::{
    early_tools::EarlyTools,
    messages::{self, Encoded, frame, invalid},
    records::{Failure, Record},
    written::{self, Previous},
};
use moepie_protocol::reply::kind;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io;

pub(super) enum Output {
    Waiting,
    Bytes(Vec<u8>),
    Finished(Vec<u8>),
    Failed(Failure),
    Correct,
}

pub(super) struct Reply {
    model: String,
    schema: bool,
    message: Option<Value>,
    stream: Stream,
    released: Option<(usize, [u8; 32])>,
    can_correct: bool,
    previous: Option<Previous>,
    pub(super) early: EarlyTools,
}

#[derive(Default)]
enum Stream {
    #[default]
    Pending,
    Open {
        reason: bool,
    },
    Complete,
}

impl Reply {
    pub(super) fn new(model: String, schema: bool) -> Self {
        Self {
            model,
            schema,
            message: None,
            stream: Stream::Pending,
            released: None,
            can_correct: false,
            previous: None,
            early: EarlyTools::default(),
        }
    }

    pub(super) fn with_correction(mut self, available: bool) -> Self {
        self.can_correct = available;
        self
    }

    fn needs_correction(&self, message: &Value) -> bool {
        self.can_correct
            && self.previous.is_none()
            && self.released.is_none()
            && written::line(message).is_some()
    }

    pub(super) fn corrected(&mut self) -> io::Result<()> {
        let mut message = self.message.take().ok_or_else(invalid)?;
        let start = written::line(&message).ok_or_else(invalid)?;
        written::trim(&mut message, start);
        self.previous = Some(Previous {
            content: message["content"].take(),
            usage: message["usage"].take(),
        });
        Ok(())
    }

    pub(super) fn disable_correction(&mut self) {
        self.can_correct = false;
    }

    pub(super) fn correction_unavailable(&mut self) -> io::Result<Output> {
        self.disable_correction();
        self.finish(None)
    }

    pub(super) fn receive(&mut self, record: Record) -> io::Result<Output> {
        match record {
            Record::StreamEvent { event } if !self.schema => self.stream(event),
            Record::Assistant {
                message,
                sidechain: false,
            } => self.assistant(message),
            Record::Result {
                subtype,
                is_error,
                api_error_status,
                result,
                errors,
                structured_output,
            } => {
                if is_error || subtype != "success" {
                    let diagnostics = result
                        .as_ref()
                        .and_then(Value::as_str)
                        .into_iter()
                        .chain(errors.iter().map(String::as_str));
                    return Ok(Output::Failed(Failure::new(api_error_status, diagnostics)));
                }
                self.finish(structured_output)
            }
            _ => Ok(Output::Waiting),
        }
    }

    fn stream(&mut self, event: Value) -> io::Result<Output> {
        match (event["type"].as_str(), &mut self.stream) {
            (Some(kind::MESSAGE_START), Stream::Pending) => {
                self.stream = Stream::Open { reason: false };
                self.message = None;
            }
            (Some(kind::BLOCK_START), Stream::Open { .. }) => {
                if event["content_block"]["type"] == "tool_use" {
                    return Err(invalid());
                }
            }
            (Some(kind::BLOCK_DELTA | kind::BLOCK_STOP), Stream::Open { .. }) => {}
            (Some(kind::MESSAGE_DELTA), Stream::Open { reason }) => {
                *reason |= event["delta"]["stop_reason"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty());
            }
            (Some(kind::MESSAGE_STOP), Stream::Open { reason: true }) => {
                self.stream = Stream::Complete;
                // Wait for the CLI turn result and for the account worker to
                // finish before telling the client the reply is complete.
                return Ok(Output::Waiting);
            }
            (Some("ping"), _) => return Ok(Output::Waiting),
            _ => return Err(invalid()),
        }
        Ok(Output::Bytes(frame(&event)?))
    }

    fn assistant(&mut self, mut message: Value) -> io::Result<Output> {
        if !matches!(self.stream, Stream::Pending) || message["model"] == "<synthetic>" {
            return Ok(Output::Waiting);
        }
        let id = message["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(invalid)?;
        if self.released.is_some()
            && (!message["stop_reason"].is_null() && message["stop_reason"] != "end_turn"
                || message["content"]
                    .as_array()
                    .is_some_and(|blocks| blocks.iter().any(|block| block["type"] != "text")))
        {
            return Err(invalid());
        }
        if let Some(previous) = &mut self.message {
            if previous["id"] != id {
                return Err(invalid());
            }
            let content = message["content"].as_array_mut().ok_or_else(invalid)?;
            let blocks = previous["content"].as_array_mut().ok_or_else(invalid)?;
            // CLI transcript rows for one message can contain a block at a
            // time. Stdout can repeat a whole snapshot of the same message.
            if content.starts_with(blocks) {
                *blocks = std::mem::take(content);
            } else if !blocks.starts_with(content) {
                blocks.append(content);
            }
            for name in ["usage", "stop_reason", "stop_sequence"] {
                if !message[name].is_null() {
                    previous[name] = std::mem::take(&mut message[name]);
                }
            }
            if previous["content"].to_string().len() > moepie_protocol::reply::LIMIT {
                return Err(invalid());
            }
        } else if !message["content"].is_array() {
            return Err(invalid());
        } else {
            self.message = Some(message);
        }
        Ok(Output::Waiting)
    }

    pub(super) fn release_text(&mut self) -> io::Result<Output> {
        let Some(message) = self.message.as_ref().filter(|message| {
            self.released.is_none()
                && matches!(self.stream, Stream::Pending)
                && !self.schema
                && self.previous.is_none()
                && message["role"] == "assistant"
                && message["stop_reason"] == "end_turn"
                && message["content"].as_array().is_some_and(|blocks| {
                    blocks
                        .iter()
                        .all(|block| block["type"] == "text" && block["text"].is_string())
                        && blocks.iter().any(|block| {
                            block["text"]
                                .as_str()
                                .is_some_and(|text| !text.trim().is_empty())
                        })
                })
        }) else {
            return Ok(Output::Waiting);
        };
        // After an early callback, even the input counts in message_start
        // can still change up to turn_duration. Never rewrite released bytes.
        if self.early.has_offers() || self.needs_correction(message) {
            return Ok(Output::Waiting);
        }
        let mut body = self.whole(message)?;
        // The local Messages encoder writes each SSE event on its own lines.
        // Keep the stop reason and final usage gated by the real CLI result.
        let (head, _) = str::from_utf8(&body)
            .map_err(|_| invalid())?
            .split_once("\nevent: message_delta\n")
            .ok_or_else(invalid)?;
        body.truncate(head.len() + 1);
        self.released = Some((body.len(), Sha256::digest(&body).into()));
        Ok(Output::Bytes(body))
    }

    pub(super) fn take_tool_message(&mut self) -> Option<Value> {
        if matches!(self.stream, Stream::Pending)
            && self
                .message
                .as_ref()
                .is_some_and(|m| m["stop_reason"] == "tool_use")
        {
            return self.message.take();
        }
        None
    }

    pub(super) fn forget_message(&mut self, id: &str) {
        if let Some(message) = self.message.take_if(|message| message["id"] == id) {
            self.early.retain_usage(&message);
        }
    }

    pub(super) fn next_round(&mut self) {
        if let Some(message) = self.message.take() {
            self.early.retain_usage(&message);
        }
        self.stream = Stream::Pending;
        self.released = None;
        self.previous = None;
    }

    pub(super) fn prepare_tool(&self, message: &mut Value) {
        if let Some(start) = written::line(message) {
            written::trim(message, start);
        }
        if let Some(previous) = &self.previous {
            previous.prepend(message);
        }
        self.early.add_usage(message);
    }

    pub(super) fn tool_message(&self, message: Value) -> io::Result<Encoded> {
        if self.released.is_some() {
            return Err(invalid());
        }
        messages::encode(&message, &self.model)
    }

    fn finish(&mut self, structured: Option<Value>) -> io::Result<Output> {
        match self.stream {
            Stream::Complete => {
                return frame(&json!({"type":kind::MESSAGE_STOP})).map(Output::Finished);
            }
            Stream::Open { .. } => return Err(invalid()),
            Stream::Pending => {}
        }
        let message = self.message.as_ref().ok_or_else(invalid)?;
        if !self.schema && message["stop_reason"] == "end_turn" && self.needs_correction(message) {
            return Ok(Output::Correct);
        }
        let mut message = self.message.take().ok_or_else(invalid)?;
        if self.schema {
            let output = structured.ok_or_else(invalid)?;
            message["content"] = json!([{"type":"text", "text":output.to_string()}]);
            message["stop_reason"] = "end_turn".into();
        } else if message["content"]
            .as_array()
            .is_some_and(|parts| parts.is_empty() || parts.iter().any(|p| p["type"] == "tool_use"))
        {
            return Err(invalid());
        }
        if let Some(previous) = self.previous.take() {
            previous.prepend(&mut message);
        }
        self.early.add_usage(&mut message);
        let mut body = self.whole(&message)?;
        if let Some((length, digest)) = self.released.take() {
            let head = body.get(..length).ok_or_else(invalid)?;
            if <[u8; 32]>::from(Sha256::digest(head)) != digest {
                return Err(invalid());
            }
            body.drain(..length);
        }
        Ok(Output::Finished(body))
    }

    fn whole(&self, message: &Value) -> io::Result<Vec<u8>> {
        Ok(messages::encode(message, &self.model)?.bytes)
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_reply.rs"]
mod tests;

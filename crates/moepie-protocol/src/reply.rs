//! Incremental reply translation. No clocks, sockets, tasks or retry policy.
mod arguments;
mod custom;
mod decode;
mod encode;
mod native;
mod thought;
pub(crate) mod usage;

use crate::{Protocol, ir::Event, sse};
use decode::Decoder;
use encode::Encoder;
pub use native::Responses;
use serde_json::Value;

// Bound one SSE record, a whole JSON reply and retained generation data.
// A healthy long-lived stream does not accumulate its raw event log.
pub const LIMIT: usize = 16 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Interrupted,
    Failed,
    Limit,
}

pub struct Translation {
    frames: sse::Frames,
    decoder: Decoder,
    encoder: Encoder,
    pending_error: Option<Error>,
}

impl Translation {
    /// The gateway supplies a request-unique fallback ID and creation time.
    pub fn new(client: Protocol, model: &str, stream: bool, id: &str, created: u64) -> Self {
        Self {
            frames: sse::Frames::default(),
            decoder: Decoder::new(
                match client {
                    Protocol::Chat => Protocol::Responses,
                    Protocol::Responses => Protocol::Chat,
                },
                id,
            ),
            encoder: Encoder::new(client, model, stream, id, created),
            pending_error: None,
        }
    }

    pub fn with_aliases(
        mut self,
        aliases: std::collections::HashMap<String, crate::ir::ToolAlias>,
    ) -> Self {
        self.encoder.aliases = aliases;
        self
    }

    pub fn complete(&self) -> bool {
        self.encoder.complete
    }

    pub fn take_error(&mut self) -> Result<(), Error> {
        self.pending_error.take().map_or(Ok(()), Err)
    }

    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        self.take_error()?;
        let mut out = Vec::new();
        if self.complete() {
            return Ok(out);
        }
        let frames = self.frames.push(bytes, |record| {
            let data = sse::data(record);
            if data.is_empty() {
                if self.encoder.streaming() && record.starts_with(b":") {
                    out.extend_from_slice(b": keepalive\n\n");
                }
                return Ok(false);
            }
            let events = self.decoder.frame(data.trim_ascii())?;
            self.encoder.write(events, &mut out)?;
            Ok(self.encoder.complete)
        });
        // A transport chunk can carry a good event followed by a failure.
        // The first event must survive regardless of the TCP split point.
        if let Err(e) = frames {
            if out.is_empty() {
                return Err(e);
            }
            self.pending_error = Some(e);
        }
        Ok(out)
    }

    /// Some providers ignore stream=true. Feed their single JSON answer
    /// through the same event collector as a stream.
    pub fn whole(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        if bytes.len() > LIMIT {
            return Err(Error::Limit);
        }
        let value = object(bytes)?;
        let mut out = Vec::new();
        let events = self.decoder.whole(&value)?;
        self.encoder.write(events, &mut out)?;
        Ok(out)
    }

    pub fn finish(&self) -> Result<(), Error> {
        if self.complete() {
            Ok(())
        } else {
            Err(Error::Interrupted)
        }
    }
}

fn object(data: &[u8]) -> Result<Value, Error> {
    let v: Value = serde_json::from_slice(data).map_err(|_| Error::Invalid)?;
    if !v.is_object() {
        return Err(Error::Invalid);
    }
    if !v["error"].is_null() {
        return Err(Error::Failed);
    }
    Ok(v)
}

// Kept together because the decoder, encoder and native phase repair use
// the same event vocabulary.
mod kind {
    pub const CREATED: &str = "response.created";
    pub const PROGRESS: &str = "response.in_progress";
    pub const ADDED: &str = "response.output_item.added";
    pub const ITEM_DONE: &str = "response.output_item.done";
    pub const PART_ADDED: &str = "response.content_part.added";
    pub const PART_DONE: &str = "response.content_part.done";
    pub const TEXT: &str = "response.output_text.delta";
    pub const TEXT_DONE: &str = "response.output_text.done";
    pub const THINK: &str = "response.reasoning_summary_text.delta";
    pub const THINK_DONE: &str = "response.reasoning_summary_text.done";
    pub const SUMMARY_ADDED: &str = "response.reasoning_summary_part.added";
    pub const SUMMARY_DONE: &str = "response.reasoning_summary_part.done";
    pub const ARGS: &str = "response.function_call_arguments.delta";
    pub const ARGS_DONE: &str = "response.function_call_arguments.done";
    pub const INPUT: &str = "response.custom_tool_call_input.delta";
    pub const INPUT_DONE: &str = "response.custom_tool_call_input.done";
    pub const COMPLETED: &str = "response.completed";
    pub const INCOMPLETE: &str = "response.incomplete";
    pub const FAILED: &str = "response.failed";
}

//! Incremental reply translation. No clocks, sockets, tasks or retry policy.
mod accumulator;
pub use accumulator::UsageAccumulator;
mod arguments;
pub use messages::{Messages, failure as messages_failure};
mod custom;
mod decode;
mod encode;
mod failure;
mod gemini;
pub use gemini::{Gemini, failure as gemini_failure};
mod messages;
mod native;
pub(crate) mod repair;
pub use repair::Repairs;
mod thought;
mod written;
pub use written::Written;
pub(crate) mod usage;

use crate::{Protocol, ir::Event, sse};
pub(crate) use decode::Decoder;
use encode::Encoder;
pub use failure::chat_failure;
pub use native::Responses;
use serde_json::Value;

// Bound one SSE record, a whole JSON reply and retained generation data.
// A healthy long-lived stream does not accumulate its raw event log.
pub const LIMIT: usize = 64 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Blocked,
    Empty,
    Interrupted,
    Read,
    Failed(Box<Value>),
    Limit,
}

/// Client-facing model and fallback identity for an upstream reply.
pub struct ReplyMeta<'a> {
    model: &'a str,
    id: &'a str,
    created: u64,
}

impl<'a> ReplyMeta<'a> {
    pub fn new(model: &'a str, id: &'a str, created: u64) -> Self {
        Self { model, id, created }
    }
}

pub struct Translation {
    frames: sse::Frames,
    decoder: Decoder,
    encoder: Encoder,
    written: Option<crate::textcalls::Events>,
    zen_free: Option<crate::quirks::zen_free::Events>,
}

impl Translation {
    /// The gateway supplies a request-unique fallback ID and creation time.
    pub fn new(client: Protocol, upstream: Protocol, meta: ReplyMeta<'_>, stream: bool) -> Self {
        let ReplyMeta { model, id, created } = meta;
        Self {
            frames: sse::Frames::default(),
            decoder: Decoder::new(upstream, client, id),
            encoder: Encoder::new(client, model, stream, id, created),
            written: None,
            zen_free: None,
        }
    }

    /// Set the advertised model before encoding an observed upstream reply.
    pub fn set_model(&mut self, model: &str) {
        self.encoder.model = model.to_owned();
    }
    pub fn with_repairs(mut self, repairs: Repairs) -> Self {
        self.decoder.repairs = repairs;
        self
    }

    pub fn with_tools(mut self, names: crate::textcalls::Names, id: &str) -> Self {
        if !names.is_empty() {
            self.written = Some(crate::textcalls::Events::new(names, id));
        }
        self
    }

    pub fn with_zen_free(mut self, zen_free: crate::quirks::zen_free::Events) -> Self {
        self.zen_free = Some(zen_free);
        self
    }

    /// Flush only a terminal interruption. The caller may append a pending
    /// echo here, after recognition and before the original client encoder.
    #[doc(hidden)]
    pub fn release_filtered(
        &mut self,
        out: &mut Vec<u8>,
        filter: impl FnOnce(Vec<Event>) -> Vec<Event>,
    ) {
        let mut events = match &mut self.written {
            Some(t) => t.release(),
            None => Vec::new(),
        };
        if let Some(z) = &mut self.zen_free {
            events = z.release(events);
        }
        let events = filter(events);
        if !events.is_empty() {
            let _ = self.encoder.write(events, out);
        }
    }

    /// Only a successful persistence operation permits emitting a short reference.
    pub fn with_signature_sink(
        mut self,
        keep: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.decoder.gemini.keep = Some(Box::new(keep));
        self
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

    pub fn has_output(&self) -> bool {
        self.encoder.has_output()
    }

    pub fn failure(&mut self, out: &mut Vec<u8>, detail: &Value) {
        self.encoder.failure(out, detail);
    }

    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        self.read(Some(bytes), &mut out)?;
        Ok(out)
    }

    pub fn interrupted(&mut self, out: &mut Vec<u8>) -> Error {
        let error = self.interrupted_filtered(out, std::convert::identity);
        self.release_filtered(out, std::convert::identity);
        error
    }

    #[doc(hidden)]
    pub fn interrupted_filtered(
        &mut self,
        out: &mut Vec<u8>,
        mut filter: impl FnMut(Vec<Event>) -> Vec<Event>,
    ) -> Error {
        if self.frames.recoverable()
            && let Err(error) = self.read_filtered(Some(b"\n\n"), out, &mut filter)
        {
            return error;
        }
        Error::Read
    }

    /// Append directly to the caller's buffer. A later error in this same
    /// chunk must leave all preceding events available for delivery.
    pub fn read(&mut self, chunk: Option<&[u8]>, out: &mut Vec<u8>) -> Result<(), Error> {
        let result = self.read_filtered(chunk, out, std::convert::identity);
        if result.is_err() {
            self.release_filtered(out, std::convert::identity);
        }
        result
    }

    /// Transform decoded batches after tool recognition and before client framing.
    /// On error, choose release_filtered for a final cut or restart_upstream for a retry.
    #[doc(hidden)]
    pub fn read_filtered(
        &mut self,
        chunk: Option<&[u8]>,
        out: &mut Vec<u8>,
        mut filter: impl FnMut(Vec<Event>) -> Vec<Event>,
    ) -> Result<(), Error> {
        if self.complete() {
            return Ok(());
        }
        self.read_events(chunk, out, &mut filter)
    }

    /// Replace only the upstream side after a cut on the same API.
    #[doc(hidden)]
    pub fn restart_upstream(&mut self, repairs: Repairs) {
        self.frames = Default::default();
        self.decoder.restart(repairs);
        if let Some(t) = &mut self.written {
            t.restart();
        }
        if let Some(z) = &mut self.zen_free {
            z.restart();
        }
    }

    fn read_events(
        &mut self,
        chunk: Option<&[u8]>,
        out: &mut Vec<u8>,
        filter: &mut dyn FnMut(Vec<Event>) -> Vec<Event>,
    ) -> Result<(), Error> {
        self.frames.read(chunk, |record| {
            let data = sse::data(record);
            // Chat and Responses determine failure from the data payload.
            if matches!(self.decoder.wire, Protocol::Messages | Protocol::Gemini) {
                sse::check_error(record, &data)?;
            }
            if data.is_empty() {
                if self.decoder.client != Protocol::Gemini
                    && self.encoder.streaming()
                    && record.starts_with(b":")
                {
                    out.extend_from_slice(b": keepalive\n\n");
                }
                return Ok(false);
            }
            let mut events = self.decoder.frame(data.trim_ascii())?;
            if let Some(t) = &mut self.written {
                events = t.filter(events)?;
            }
            if let Some(z) = &mut self.zen_free {
                events = z.filter(events)?;
            }
            self.encoder.write(filter(events), out)?;
            Ok(self.encoder.complete)
        })?;
        if chunk.is_none() && !self.complete() {
            let mut events = self.decoder.eof()?;
            if let Some(t) = &mut self.written {
                events = t.filter(events)?;
            }
            if let Some(z) = &mut self.zen_free {
                events = z.filter(events)?;
            }
            self.encoder.write(filter(events), out)?;
        }
        Ok(())
    }

    /// Write already decoded account events through the normal client encoder.
    #[doc(hidden)]
    pub fn write_events(&mut self, mut events: Vec<Event>, out: &mut Vec<u8>) -> Result<(), Error> {
        if let Some(t) = &mut self.written {
            events = t.filter(events)?;
        }
        if let Some(z) = &mut self.zen_free {
            events = z.filter(events)?;
        }
        self.encoder.write(events, out)
    }

    /// Some providers ignore stream=true. Feed their single JSON answer
    /// through the same event collector as a stream.
    pub fn whole(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        if bytes.len() > LIMIT {
            return Err(Error::Limit);
        }
        let value = self.decoder.object(bytes)?;
        let mut out = Vec::new();
        let events = self.decoder.whole(&value)?;
        self.write_events(events, &mut out)?;
        Ok(out)
    }
}

// Relays sometimes include an empty error envelope on every successful
// delta. Only an explicit failure marker or a populated field is decisive.
#[doc(hidden)]
pub fn has_error(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::String(s) => !s.is_empty(),
        Value::Object(fields) => fields.values().any(has_error),
        _ => true,
    }
}

pub fn check_failure(v: &Value) -> Result<(), Error> {
    let response = &v["response"];
    let detail = if has_error(&v["error"]) {
        &v["error"]
    } else if has_error(&response["error"]) {
        &response["error"]
    } else if matches!(
        crate::string(&v["type"]),
        kind::FAILED | "error" | "response.cancelled"
    ) || matches!(crate::string(&v["status"]), "failed" | "cancelled")
        || matches!(crate::string(&response["status"]), "failed" | "cancelled")
    {
        v
    } else {
        return Ok(());
    };
    Err(Error::Failed(Box::new(detail.clone())))
}

fn object(data: &[u8]) -> Result<Value, Error> {
    checked(serde_json::from_slice(data).map_err(|_| Error::Invalid)?)
}

fn checked(v: Value) -> Result<Value, Error> {
    if !v.is_object() {
        return Err(Error::Invalid);
    }
    check_failure(&v)?;
    Ok(v)
}

// Kept together because the decoder, encoder and native phase repair use
// the same event vocabulary.
#[doc(hidden)]
pub mod kind {
    pub const MESSAGE_START: &str = "message_start";
    pub const BLOCK_START: &str = "content_block_start";
    pub const BLOCK_DELTA: &str = "content_block_delta";
    pub const BLOCK_STOP: &str = "content_block_stop";
    pub const MESSAGE_DELTA: &str = "message_delta";
    pub const MESSAGE_STOP: &str = "message_stop";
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

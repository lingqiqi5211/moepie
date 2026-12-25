//! One decoder per upstream attempt. SSE errors leave earlier events in the
//! caller's buffer. A clean end still needs a candidate finish reason.
use super::written::Written;
use crate::{
    Protocol, gemini,
    ir::{Event, Opaque},
    reply::{self, Decoder, Error},
    sse, string,
};
use serde_json::{Value, json};

pub struct Reply {
    frames: sse::Frames,
    state: State,
}
struct State {
    decoder: Decoder,
    model: Option<String>,
    calls: Written,
    searched: bool,
    done: bool,
}

impl Reply {
    pub fn new(client: Protocol, id: &str) -> Self {
        Self {
            frames: sse::Frames::default(),
            state: State {
                decoder: Decoder::new(Protocol::Gemini, client, id),
                model: None,
                calls: Written::default(),
                searched: false,
                done: false,
            },
        }
    }
    /// The caller can shorten a signature only after saving it successfully.
    pub fn with_signature_sink(
        mut self,
        keep: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.state.decoder.gemini.keep = Some(Box::new(keep));
        self
    }
    pub fn model(&self) -> Option<&str> {
        self.state.model.as_deref()
    }
    pub fn whole(&mut self, data: &[u8]) -> Result<Vec<Event>, Error> {
        if data.len() > reply::LIMIT {
            return Err(Error::Limit);
        }
        let mut out = Vec::new();
        self.state.chunk(data, &mut out)?;
        self.state.end(&mut out)?;
        Ok(out)
    }
    /// Feed bytes, then None for clean EOF. Drop this attempt on error.
    pub fn read(&mut self, chunk: Option<&[u8]>, out: &mut Vec<Event>) -> Result<(), Error> {
        let state = &mut self.state;
        if state.done {
            return Ok(());
        }
        self.frames.read(chunk, |record| {
            let data = sse::data(record);
            sse::check_error(record, &data)?;
            let data = data.trim_ascii();
            if data == b"[DONE]" {
                state.end(out)?;
                return Ok(true);
            }
            if !data.is_empty()
                && let Err(e) = state.chunk(data, out)
                && e != Error::Invalid
            {
                return Err(e);
            }
            Ok(false)
        })?;
        if chunk.is_none() && !state.done {
            state.end(out)?;
        }
        Ok(())
    }
}

impl State {
    fn end(&mut self, out: &mut Vec<Event>) -> Result<(), Error> {
        out.extend(self.decoder.eof()?);
        self.done = true;
        Ok(())
    }
    fn chunk(&mut self, data: &[u8], out: &mut Vec<Event>) -> Result<(), Error> {
        let mut v = self.decoder.object(data)?;
        let root = if v["response"].is_object() {
            &mut v["response"]
        } else {
            &mut v
        };
        self.model
            .get_or_insert_with(|| string(&root["modelVersion"]).to_owned());
        let mut events = Vec::new();
        let mut signatures = std::collections::VecDeque::new();
        if let Some(Value::Array(candidates)) = root.get_mut("candidates") {
            // Grounding follows the content, but precedes a call recovered
            // from the finish message. Split only that final synthetic part.
            let mut stopped = self.decoder.gemini.stopped;
            for mut c in std::mem::take(candidates) {
                if c.is_object() {
                    self.candidate(&mut c, &mut signatures);
                    let reason = string(&c["finishReason"]);
                    if !stopped
                        && matches!(reason, "MALFORMED_FUNCTION_CALL" | "UNEXPECTED_TOOL_CALL")
                    {
                        let mut parts = Vec::new();
                        self.calls.finish(string(&c["finishMessage"]), &mut parts);
                        if !parts.is_empty() {
                            let reason = c["finishReason"].take();
                            candidates.push(c);
                            c = json!({"content":{"parts":parts},"finishReason":reason});
                        }
                    }
                    stopped |= !string(&c["finishReason"]).is_empty();
                }
                candidates.push(c);
            }
        }
        self.decoder.gemini(root, &mut events)?;
        events.retain(|e| {
            !matches!(e, Event::Search(_)) || !std::mem::replace(&mut self.searched, true)
        });
        for e in &mut events {
            if let Event::TextSignature(sig) = e
                && signatures.pop_front() == Some(true)
            {
                *e = Event::Signature(Opaque {
                    issuer: "gemini".into(),
                    data: std::mem::take(sig),
                });
            }
        }
        out.extend(self.decoder.check_reply(events)?);
        Ok(())
    }
    fn candidate(&mut self, c: &mut Value, signatures: &mut std::collections::VecDeque<bool>) {
        let mut out = Vec::new();
        if let Some(Value::Array(parts)) = c.pointer_mut("/content/parts") {
            for part in std::mem::take(parts) {
                if part["functionCall"].is_object() {
                    self.calls.tools = true;
                }
                if part["thought"] == true
                    || part["functionCall"].is_object()
                    || !string(&part["inlineData"]["data"]).is_empty()
                {
                    self.calls.flush(&mut out);
                    // The native decoder ignores signatures on reasoning. Feed
                    // them as separate parts, retaining their original kind.
                    if part["thought"] == true
                        && !part["functionCall"].is_object()
                        && !string(&part["thoughtSignature"]).is_empty()
                    {
                        signatures.push_back(true);
                        let sig = part["thoughtSignature"].clone();
                        out.push(part);
                        out.push(json!({"thoughtSignature":sig}));
                    } else {
                        out.push(part);
                    }
                } else {
                    let code = gemini::code(&part);
                    self.calls.text(
                        code.as_deref().unwrap_or_else(|| string(&part["text"])),
                        &mut out,
                    );
                    if let Some(sig) = part["thoughtSignature"].as_str().filter(|s| !s.is_empty()) {
                        self.calls.flush(&mut out);
                        signatures.push_back(false);
                        out.push(json!({"thoughtSignature":sig}));
                    }
                }
            }
        }
        let reason = string(&c["finishReason"]);
        if !reason.is_empty() || c["groundingMetadata"].is_object() {
            self.calls.flush(&mut out);
        }
        if !out.is_empty() {
            c["content"]["parts"] = Value::Array(out);
        }
    }
}

//! One decoder per upstream attempt. SSE errors leave earlier events in the
//! caller's buffer. A clean end still needs a candidate finish reason.
use super::written::Written;
use crate::{
    Protocol, array, gemini,
    ir::{Event, Opaque},
    reply::{self, Decoder, Error},
    sse, string, wire,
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

// Google can serialize a successful RPC status with all defaults present.
// Explicit failure markers are still checked by the shared decoder.
fn empty_status(v: &Value) -> bool {
    match v {
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::Array(a) => a.is_empty(),
        Value::Object(m) => m.values().all(empty_status),
        Value::Null | Value::Bool(false) => true,
        _ => v == "",
    }
}

fn envelope(data: &[u8]) -> Result<Value, Error> {
    let mut v = wire::parse(data, Protocol::Gemini).map_err(|_| Error::Invalid)?;
    for path in ["/error", "/response/error"] {
        if let Some(status) = v.pointer_mut(path)
            && empty_status(status)
        {
            *status = Value::Null;
        }
    }
    Ok(v)
}

impl State {
    fn end(&mut self, out: &mut Vec<Event>) -> Result<(), Error> {
        if self.decoder.gemini.stopped
            && let Some(text) = self.calls.take_tail()
        {
            out.extend(self.decoder.check_reply(vec![Event::Text(text)])?);
        }
        out.extend(self.decoder.eof()?);
        self.done = true;
        Ok(())
    }
    fn chunk(&mut self, data: &[u8], out: &mut Vec<Event>) -> Result<(), Error> {
        let mut v = self.decoder.prepare_object(envelope(data)?)?;
        let root = if v["response"].is_object() {
            &mut v["response"]
        } else {
            &mut v
        };
        // Reject the whole malformed chunk before touching buffered text or model state.
        if array(&root["candidates"])
            .iter()
            .any(|c| !c["content"].is_null() && !c["content"].is_object())
        {
            return Ok(());
        }
        let model = string(&root["modelVersion"]);
        if !model.is_empty() {
            self.model.get_or_insert_with(|| model.to_owned());
        }
        let mut events = Vec::new();
        let mut signatures = std::collections::VecDeque::new();
        if let Some(Value::Array(candidates)) = root.get_mut("candidates") {
            // Grounding follows the content, but precedes a call recovered
            // from the finish message. Split only that final synthetic part.
            let mut stopped = self.decoder.gemini.stopped;
            for mut c in std::mem::take(candidates) {
                if c.is_object() {
                    self.candidate(&mut c, &mut signatures, stopped);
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
    fn candidate(
        &mut self,
        c: &mut Value,
        signatures: &mut std::collections::VecDeque<bool>,
        stopped: bool,
    ) {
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
        let search = if self.searched {
            if let Some(meta) = c.get_mut("groundingMetadata") {
                *meta = Value::Null;
            }
            false
        } else {
            let meta = &c["groundingMetadata"];
            array(&meta["webSearchQueries"])
                .iter()
                .any(Value::is_string)
                || array(&meta["groundingChunks"])
                    .iter()
                    .any(|h| !string(&h["web"]["uri"]).is_empty())
        };
        self.searched |= search;
        if search || !stopped && !string(&c["finishReason"]).is_empty() {
            self.calls.flush(&mut out);
        }
        if !out.is_empty() {
            c["content"]["parts"] = Value::Array(out);
        }
    }
}

//! Native stream relay. Keep provider extensions, raw argument spelling and
//! candidate layout intact, replacing only the advertised model version.
use super::{Error, LIMIT, check_failure};
use crate::{
    chat::span,
    messages::{Fields, field},
    sse,
};
use serde_json::{Value, json, value::RawValue};
use std::ops::Range;

pub fn failure(out: &mut Vec<u8>, detail: &Value) {
    let (code, status) = match detail["code"].as_u64() {
        Some(400) => (400, "INVALID_ARGUMENT"),
        Some(401) => (401, "UNAUTHENTICATED"),
        Some(403) => (403, "PERMISSION_DENIED"),
        Some(404) => (404, "NOT_FOUND"),
        Some(429) => (429, "RESOURCE_EXHAUSTED"),
        Some(500) => (500, "INTERNAL"),
        Some(503) => (503, "UNAVAILABLE"),
        _ => (502, "UNAVAILABLE"),
    };
    out.extend_from_slice(b"data: ");
    serde_json::to_writer(
        &mut *out,
        &json!({"error":{"code":code,"status":status,"message":detail["message"]}}),
    )
    .expect("error event");
    out.extend_from_slice(b"\n\n");
}

pub struct Gemini {
    frames: sse::Frames,
    state: State,
}

#[derive(Default)]
struct State {
    model: String,
    seen: bool,
    candidate: bool,
    stopped: bool,
}

impl State {
    fn record(&mut self, data: &[u8]) -> Result<[Option<Range<usize>>; 2], Error> {
        let fields: Fields = serde_json::from_slice(data).map_err(|_| Error::Invalid)?;
        let nested = fields
            .get("response")
            .and_then(|s| serde_json::from_str::<Fields>(s.get()).ok());
        let current = nested.as_ref().unwrap_or(&fields);
        // Inspect the envelope without decoding inlineData into owned strings.
        if [current, &fields].iter().any(|f| {
            f.contains_key("error") || matches!(field(f, "status").as_str(), "failed" | "cancelled")
        }) || fields.contains_key("type")
        {
            check_failure(&serde_json::from_slice(data).map_err(|_| Error::Invalid)?)?;
        }
        let candidates = current
            .get("candidates")
            .and_then(|s| serde_json::from_str::<Vec<&RawValue>>(s.get()).ok())
            .unwrap_or_default();
        if !self.seen
            && candidates.is_empty()
            && current
                .get("promptFeedback")
                .and_then(|s| serde_json::from_str::<Fields>(s.get()).ok())
                .is_some_and(|f| !field(&f, "blockReason").is_empty())
        {
            return Err(Error::Blocked);
        }
        self.seen = true;
        self.candidate |= !candidates.is_empty();
        self.stopped |= candidates.iter().any(|c| {
            serde_json::from_str::<Fields>(c.get())
                .is_ok_and(|f| !field(&f, "finishReason").is_empty())
        });
        // Both levels may name the model. Restrict edits to these two slots,
        // in wire order, without decoding or rewriting provider extensions.
        let version = |f: &Fields<'_>| {
            f.get("modelVersion")
                .filter(|_| !self.model.is_empty())
                .map(|m| span(data, m))
        };
        let mut names = [version(&fields), nested.as_ref().and_then(version)];
        if let [Some(a), Some(b)] = &names
            && a.start > b.start
        {
            names.swap(0, 1);
        }
        Ok(names)
    }
    fn end(&self) -> Result<(), Error> {
        if self.candidate && !self.stopped {
            Err(Error::Interrupted)
        } else if !self.seen {
            Err(Error::Invalid)
        } else {
            Ok(())
        }
    }
}

impl Gemini {
    pub fn new(model: &str) -> Self {
        Self {
            frames: Default::default(),
            state: State {
                model: model.into(),
                ..Default::default()
            },
        }
    }
    pub fn keep_vendor(&mut self) {
        self.state.model.clear();
    }
    pub fn whole(&mut self, data: &[u8]) -> Result<Vec<u8>, Error> {
        if data.len() > LIMIT {
            return Err(Error::Limit);
        }
        self.whole_owned(data.to_vec())
    }
    pub fn whole_owned(&mut self, mut data: Vec<u8>) -> Result<Vec<u8>, Error> {
        if data.len() > LIMIT {
            return Err(Error::Limit);
        }
        for at in self.state.record(&data)?.into_iter().rev().flatten() {
            data.splice(at, serde_json::to_vec(&self.state.model).expect("model"));
        }
        self.state.end()?;
        Ok(data)
    }
    pub fn read(&mut self, chunk: Option<&[u8]>, out: &mut Vec<u8>) -> Result<(), Error> {
        self.frames.read(chunk, |record| {
            let data = sse::data(record);
            sse::check_error(record, &data)?;
            if data.is_empty() {
                if record.starts_with(b":") {
                    out.extend_from_slice(b": keepalive\n\n");
                }
            } else if data.trim_ascii() != b"[DONE]" {
                let model = match self.state.record(&data) {
                    Ok(model) => model,
                    Err(Error::Invalid) => return Ok(false),
                    Err(e) => return Err(e),
                };
                out.reserve(data.len() + 8);
                out.extend_from_slice(b"data: ");
                let mut offset = 0;
                for at in model.into_iter().flatten() {
                    out.extend_from_slice(&data[offset..at.start]);
                    serde_json::to_writer(&mut *out, &self.state.model).expect("model");
                    offset = at.end;
                }
                out.extend_from_slice(&data[offset..]);
                out.extend_from_slice(b"\n\n");
            }
            Ok(false)
        })?;
        if chunk.is_none() {
            self.state.end()?;
        }
        Ok(())
    }
    /// A complete final record already reached the downstream. A later
    /// transport error cannot retract that finishReason.
    pub fn stopped(&self) -> bool {
        self.state.stopped
    }
    pub fn interrupted(&mut self, out: &mut Vec<u8>) -> Error {
        if self.frames.recoverable()
            && let Err(e) = self.read(Some(b"\n\n"), out)
        {
            return e;
        }
        Error::Read
    }
}

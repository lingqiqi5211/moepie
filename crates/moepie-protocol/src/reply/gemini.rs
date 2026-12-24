//! Native stream relay. Keep provider extensions, raw argument spelling and
//! candidate layout intact, replacing only the advertised model version.
use super::{Error, LIMIT, check_failure};
use crate::{array, chat::span, messages::Fields, sse, string, wire};
use serde_json::{Value, json};

pub fn failure(out: &mut Vec<u8>, detail: &Value) {
    out.extend_from_slice(b"data: ");
    serde_json::to_writer(
        &mut *out,
        &json!({"error":{"code":502,"status":"UNAVAILABLE","message":detail["message"]}}),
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
    fn record(&mut self, data: &[u8]) -> Result<Vec<u8>, Error> {
        let v: Value = serde_json::from_slice(data).map_err(|_| Error::Invalid)?;
        check_failure(&v)?;
        let fields: Fields = serde_json::from_slice(data).map_err(|_| Error::Invalid)?;
        self.seen = true;
        for c in array(&v["candidates"]) {
            self.candidate = true;
            self.stopped |= !string(&c["finishReason"]).is_empty();
        }
        if let Some(m) = fields.get("modelVersion") {
            return Ok(wire::apply(
                data,
                vec![(span(data, m), json!(self.model).to_string().into_bytes())],
            ));
        }
        Ok(data.to_vec())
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
    pub fn whole(&mut self, data: &[u8]) -> Result<Vec<u8>, Error> {
        if data.len() > LIMIT {
            return Err(Error::Limit);
        }
        let bytes = self.state.record(data)?;
        self.state.end()?;
        Ok(bytes)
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
                let bytes = self.state.record(&data)?;
                out.extend_from_slice(b"data: ");
                out.extend(bytes);
                out.extend_from_slice(b"\n\n");
            }
            Ok(false)
        })?;
        if chunk.is_none() {
            self.state.end()?;
        }
        Ok(())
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

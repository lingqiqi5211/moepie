//! Native Responses stays on the wire. Restore only response.model and add
//! missing assistant phases, never touch tool payloads with a `model` field.
use super::{Error, LIMIT, kind::*};
use crate::{chat::span, sse, string};
use serde::Deserialize;
use serde_json::{Value, value::RawValue};

#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(borrow)]
    response: Option<&'a RawValue>,
    #[serde(borrow)]
    model: Option<&'a RawValue>,
}

fn patch(bytes: &[u8], event: bool, model: &[u8]) -> Vec<u8> {
    let field = || {
        let outer: Envelope<'_> = serde_json::from_slice(bytes).ok()?;
        if !event {
            return outer.model;
        }
        serde_json::from_str::<Envelope<'_>>(outer.response?.get())
            .ok()?
            .model
    };
    let Some(raw) = field().filter(|s| s.get().starts_with('"')) else {
        return bytes.to_vec();
    };
    let at = span(bytes, raw);
    [&bytes[..at.start], model, &bytes[at.end..]].concat()
}

fn missing(item: &Value) -> bool {
    item["type"] == "message"
        && (item.get("role").is_none() || item["role"] == "assistant")
        && string(&item["phase"]).is_empty()
}

fn phases(response: &mut Value) -> bool {
    let done = response["status"] == "completed";
    let Some(items) = response.get_mut("output").and_then(Value::as_array_mut) else {
        return false;
    };
    let Some(last) = items.iter().rposition(|m| m["type"] != "reasoning") else {
        return false;
    };
    let mut changed = false;
    for (i, item) in items.iter_mut().enumerate() {
        if missing(item) && (i < last || done) {
            item["phase"] = if i < last {
                "commentary"
            } else {
                "final_answer"
            }
            .into();
            changed = true;
        }
    }
    changed
}

pub struct Responses {
    frames: sse::Frames,
    repairs: super::Repairs,
    model: Vec<u8>,
    keep_vendor: bool,
    pending: Option<(Vec<u8>, Value)>,
    complete: bool,
    id: String,
    created: u64,
    next: u64,
}

impl Responses {
    pub fn new(model: &str) -> Self {
        Self {
            frames: sse::Frames::default(),
            repairs: Default::default(),
            model: serde_json::to_vec(model).expect("JSON string"),
            keep_vendor: false,
            pending: None,
            complete: false,
            id: String::new(),
            created: 0,
            next: 0,
        }
    }

    pub fn with_repairs(mut self, repairs: super::Repairs) -> Self {
        self.repairs = repairs;
        self
    }
    pub fn keep_vendor(&mut self) {
        self.keep_vendor = true;
    }
    pub fn with_identity(mut self, id: &str, created: u64) -> Self {
        self.id = format!("resp_{id}");
        self.created = created;
        self
    }

    /// Resume the identity and numbering already delivered to the client.
    pub fn resume(mut self, id: &str, created: u64, next: u64) -> Self {
        self.id = id.to_owned();
        self.created = created;
        self.next = next;
        self
    }

    pub fn failure(&mut self, out: &mut Vec<u8>, detail: &Value) {
        // A held item.done still belongs before the failure, without a
        // speculative final_answer phase.
        if let Some((old, _)) = self.pending.take() {
            write(out, &old, None);
        }
        let model: String = serde_json::from_slice(&self.model).expect("JSON string");
        super::failure::response_failure(
            out,
            detail,
            &self.id,
            self.created,
            &model,
            self.next,
            Vec::new(),
        );
    }

    pub fn whole(&self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        if bytes.len() > LIMIT {
            return Err(Error::Limit);
        }
        let patched = if self.keep_vendor {
            bytes.to_vec()
        } else {
            patch(bytes, false, &self.model)
        };
        let mut v = super::object(&patched)?;
        Ok(if self.repairs.output(&mut v, &self.id) | phases(&mut v) {
            v.to_string().into_bytes()
        } else {
            patched
        })
    }

    pub fn complete(&self) -> bool {
        self.complete
    }

    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        self.read(Some(bytes), &mut out)?;
        Ok(out)
    }

    pub fn interrupted(&mut self, out: &mut Vec<u8>) -> Error {
        if self.frames.recoverable()
            && let Err(error) = self.read(Some(b"\n\n"), out)
        {
            return error;
        }
        Error::Read
    }

    pub fn read(&mut self, chunk: Option<&[u8]>, out: &mut Vec<u8>) -> Result<(), Error> {
        if self.complete {
            return Ok(());
        }
        self.frames.read(chunk, |record| {
            let data = sse::data(record);
            if data.trim_ascii() == b"[DONE]" {
                return Err(Error::Interrupted);
            }
            let mut v = serde_json::from_slice::<Value>(&data).unwrap_or_default();
            // A failing event can have no identity or a different one. Keep
            // the identity the client has already seen on response.created.
            let status = super::check_failure(&v);
            if status.is_ok() || self.next == 0 {
                if let Some(id) = v["response"]["id"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 256)
                {
                    self.id = id.to_owned();
                }
                if let Some(created) = v["response"]["created_at"].as_u64().filter(|&t| t > 0) {
                    self.created = created;
                }
            }
            status?;
            if v.is_object() {
                self.next = self
                    .next
                    .max(v["sequence_number"].as_u64().unwrap_or_default())
                    .saturating_add(1);
            }
            let changed = self.repairs.responses(&mut v, &self.id)?;
            let kind = string(&v["type"]).to_owned();
            // Only an unphased item.done needs one event of lookahead. Text
            // and argument deltas never wait for the final response.
            if let Some((old, mut item)) = self.pending.take() {
                if kind == COMPLETED {
                    item["item"]["phase"] = "final_answer".into();
                } else if kind == ADDED && v["item"]["type"] != "reasoning" {
                    item["item"]["phase"] = "commentary".into();
                }
                write(out, &old, Some(item.to_string().as_bytes()));
            }
            self.complete = matches!(kind.as_str(), COMPLETED | INCOMPLETE);
            if kind == ITEM_DONE && missing(&v["item"]) {
                self.pending = Some((record.to_vec(), v));
            } else if v["response"].is_object() {
                let patched = if (self.complete && phases(&mut v["response"])) || changed {
                    if !self.keep_vendor && v["response"]["model"].is_string() {
                        v["response"]["model"] =
                            serde_json::from_slice(&self.model).expect("JSON string");
                    }
                    v.to_string().into_bytes()
                } else if self.keep_vendor {
                    write(out, record, None);
                    return Ok(self.complete);
                } else {
                    patch(&data, true, &self.model)
                };
                write(out, record, Some(&patched));
            } else if changed {
                write(out, record, Some(v.to_string().as_bytes()));
            } else {
                write(out, record, None);
            }
            Ok(self.complete)
        })?;
        if chunk.is_none() && !self.complete {
            return Err(Error::Interrupted);
        }
        Ok(())
    }
}

pub(super) fn write(out: &mut Vec<u8>, record: &[u8], data: Option<&[u8]>) {
    let mut sent = false;
    for line in record.split_inclusive(|b| *b == b'\n') {
        if line.starts_with(b"data:")
            && let Some(data) = data
        {
            if !sent {
                out.extend_from_slice(b"data: ");
                out.extend_from_slice(data);
                out.push(b'\n');
                sent = true;
            }
        } else {
            out.extend_from_slice(line);
        }
    }
    out.push(b'\n');
}

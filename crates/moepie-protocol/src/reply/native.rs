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
    model: Vec<u8>,
    pending: Option<(Vec<u8>, Value)>,
    complete: bool,
}

impl Responses {
    pub fn new(model: &str) -> Self {
        Self {
            frames: sse::Frames::default(),
            model: serde_json::to_vec(model).expect("JSON string"),
            pending: None,
            complete: false,
        }
    }

    pub fn whole(&self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        if bytes.len() > LIMIT {
            return Err(Error::Limit);
        }
        let patched = patch(bytes, false, &self.model);
        let mut v: Value = serde_json::from_slice(&patched).map_err(|_| Error::Invalid)?;
        if !v.is_object() {
            return Err(Error::Invalid);
        }
        Ok(if phases(&mut v) {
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
        self.frames.push(bytes, |record| {
            let data = sse::data(record);
            let mut v = serde_json::from_slice::<Value>(&data).unwrap_or_default();
            let kind = string(&v["type"]).to_owned();
            // Only an unphased item.done needs one event of lookahead. Text
            // and argument deltas never wait for the final response.
            if let Some((old, mut item)) = self.pending.take() {
                if kind == COMPLETED {
                    item["item"]["phase"] = "final_answer".into();
                } else if kind == ADDED && v["item"]["type"] != "reasoning" {
                    item["item"]["phase"] = "commentary".into();
                }
                write(&mut out, &old, Some(item.to_string().as_bytes()));
            }
            self.complete = matches!(
                kind.as_str(),
                COMPLETED | INCOMPLETE | FAILED | "error" | "response.cancelled"
            );
            if kind == ITEM_DONE && missing(&v["item"]) {
                self.pending = Some((record.to_vec(), v));
            } else if v["response"].is_object() {
                let patched = if self.complete && phases(&mut v["response"]) {
                    if v["response"]["model"].is_string() {
                        v["response"]["model"] =
                            serde_json::from_slice(&self.model).expect("JSON string");
                    }
                    v.to_string().into_bytes()
                } else {
                    patch(&data, true, &self.model)
                };
                write(&mut out, record, Some(&patched));
            } else {
                write(&mut out, record, None);
            }
            Ok(self.complete)
        })?;
        Ok(out)
    }
}

fn write(out: &mut Vec<u8>, record: &[u8], data: Option<&[u8]>) {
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

//! Native Chat compatibility. Inspect only lines with potentially affected
//! fields. A normal line keeps the provider's spelling and extension fields.
use crate::{Protocol, array, reply::usage, request::text, string};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Tidy {
    choices: HashMap<u64, Slots>,
    retained: usize,
}

#[derive(Default)]
pub(crate) struct Slots {
    explicit: HashMap<u64, usize>,
    ids: HashMap<String, usize>,
    last: Option<usize>,
    named: Vec<bool>,
    valid: usize,
}

impl Slots {
    // A new named ID may reuse an upstream index. Argument fragments may
    // repeat an ID, omit the index, or supply an empty name after the start.
    pub(crate) fn locate(&mut self, call: &Value, position: usize) -> (usize, bool, bool) {
        let id = string(&call["id"]);
        let has_name = call["function"]["name"].is_string();
        let named = !string(&call["function"]["name"]).is_empty();
        let index = call["index"].as_u64();
        let known = self.ids.get(id).copied().or_else(|| {
            if named && !id.is_empty() {
                return None;
            }
            match index {
                Some(index) => self.explicit.get(&index).copied(),
                None if position == 0 && !named => self.last,
                None => None,
            }
        });
        let n = known.unwrap_or_else(|| {
            let n = self.named.len();
            self.named.push(has_name);
            self.valid += usize::from(has_name);
            if !id.is_empty() {
                self.ids.insert(id.to_owned(), n);
            }
            n
        });
        if let Some(index) = index {
            self.explicit.insert(index, n);
        }
        self.last = Some(n);
        (n, known.is_none(), self.named[n])
    }
}

impl Tidy {
    pub(super) fn repair(
        &mut self,
        bytes: &[u8],
        stream: bool,
        repairs: &mut crate::reply::Repairs,
    ) -> Result<Option<Vec<u8>>, crate::reply::Error> {
        let Ok(raw) = std::str::from_utf8(bytes) else {
            return Ok(None);
        };
        if !repairs.observes() && !Self::relevant(raw, stream) {
            return Ok(None);
        }
        let Ok(mut v) = serde_json::from_str(raw) else {
            return Ok(None);
        };
        let changed = repairs.chat(&mut v)?;
        Ok(self.tidy(v, stream, changed))
    }
    fn relevant(raw: &str, stream: bool) -> bool {
        [
            "\"tool_calls\"",
            "\"reasoning_content\"",
            "\"cache_read_input_tokens\"",
            "\"cache_creation_input_tokens\"",
            "\"prompt_cache_hit_tokens\"",
            "\"cached_tokens\"",
            "\"thinking\"",
            "\"text\"",
        ]
        .iter()
        .any(|key| raw.contains(key))
            || (stream && raw.contains("\"finish_reason\""))
    }
    fn tidy(&mut self, mut v: Value, stream: bool, mut changed: bool) -> Option<Vec<u8>> {
        changed |= mend_usage(&mut v);
        let id = string(&v["id"]);
        let id = if id.len() <= 256 {
            id.to_owned()
        } else {
            String::new()
        };
        if let Some(choices) = v.get_mut("choices").and_then(Value::as_array_mut) {
            for (position, c) in choices.iter_mut().enumerate() {
                let choice = c["index"].as_u64().unwrap_or(position as u64);
                if stream && c["finish_reason"] == "" {
                    c["finish_reason"] = Value::Null;
                    changed = true;
                }
                let field = if stream { "delta" } else { "message" };
                if c[field].is_object() {
                    let msg = &mut c[field];
                    changed |= flatten(msg);
                    if stream && msg["reasoning_content"] == "" {
                        msg.as_object_mut()?.remove("reasoning_content");
                        changed = true;
                    }
                    if let Some(calls) = msg.get_mut("tool_calls").and_then(Value::as_array_mut) {
                        // An untrusted stream must not grow maps without bound.
                        self.retained += calls
                            .iter()
                            .map(|call| string(&call["id"]).len() + 256)
                            .sum::<usize>();
                        if self.retained > crate::reply::LIMIT {
                            return None;
                        }
                        if !calls.is_empty() {
                            let state = self.choices.entry(choice).or_default();
                            let mut pos = 0;
                            calls.retain_mut(|call| {
                                let (slot, first, valid) = if stream {
                                    state.locate(call, pos)
                                } else {
                                    let valid = call["function"]["name"].is_string();
                                    state.valid += usize::from(valid);
                                    (pos, true, valid)
                                };
                                pos += 1;
                                if !valid {
                                    changed = true;
                                    return false;
                                }
                                if stream && call["index"].as_u64() != Some(slot as u64) {
                                    call["index"] = slot.into();
                                    changed = true;
                                }
                                if string(&call["id"]).is_empty() {
                                    if first && !string(&call["function"]["name"]).is_empty() {
                                        call["id"] = format!("call_{id}_{choice}_{slot}").into();
                                        changed = true;
                                    } else if let Some(obj) = call.as_object_mut() {
                                        changed |= obj.remove("id").is_some();
                                    }
                                }
                                if stream
                                    && string(&call["function"]["name"]).is_empty()
                                    && let Some(f) =
                                        call.get_mut("function").and_then(Value::as_object_mut)
                                {
                                    changed |= f.remove("name").is_some();
                                }
                                true
                            });
                        }
                        if calls.is_empty() {
                            msg.as_object_mut()?.remove("tool_calls");
                            changed = true;
                        }
                    }
                }
                if let Some(state) = self.choices.get(&choice) {
                    if state.valid > 0 && c["finish_reason"] == "stop" {
                        c["finish_reason"] = "tool_calls".into();
                        changed = true;
                    } else if state.valid == 0 && c["finish_reason"] == "tool_calls" {
                        c["finish_reason"] = "stop".into();
                        changed = true;
                    }
                }
            }
        }
        changed.then(|| v.to_string().into_bytes())
    }
}

fn flatten(m: &mut Value) -> bool {
    let parts = array(&m["content"]);
    if parts.is_empty()
        || parts
            .iter()
            .any(|p| !matches!(string(&p["type"]), "text" | "thinking"))
    {
        return false;
    }
    let mut visible = String::new();
    let mut thought = string(&m["reasoning_content"]).to_owned();
    for part in parts {
        if part["type"] == "text" {
            visible.push_str(string(&part["text"]));
        } else {
            thought.push_str(&text(&part["thinking"]));
        }
    }
    m["content"] = visible.into();
    if !thought.is_empty() {
        m["reasoning_content"] = thought.into();
    }
    true
}

fn mend_usage(v: &mut Value) -> bool {
    let Some(u) = v.get_mut("usage").filter(|u| u.is_object()) else {
        return false;
    };
    let info = usage::read(u, Protocol::Chat);
    let read = info.cache_read.unwrap_or(0);
    let write = info.cache_write.unwrap_or(0);
    if read == 0 && write == 0 {
        return false;
    }
    let same_prompt = info.input == u["prompt_tokens"].as_u64();
    let details = &mut u["prompt_tokens_details"];
    if details["cached_tokens"] == read
        && details["cache_write_tokens"].as_u64().unwrap_or(0) == write
        && same_prompt
    {
        return false;
    }
    if !details.is_object() {
        *details = json!({});
    }
    details["cached_tokens"] = read.into();
    if write > 0 {
        details["cache_write_tokens"] = write.into();
    }
    if let Some(input) = info.input {
        let previous = u["prompt_tokens"].as_u64().unwrap_or(0);
        u["prompt_tokens"] = input.into();
        if let Some(total) = u["total_tokens"].as_u64() {
            u["total_tokens"] = total.saturating_add(input.saturating_sub(previous)).into();
        }
    }
    true
}

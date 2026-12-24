use super::*;
use crate::{array, string};

pub(super) struct Chat {
    lane: Stream,
    id: String,
    envelope: Value,
    partial: Vec<u8>,
    passthrough: bool,
}
impl Chat {
    pub fn new(names: Names, id: &str) -> Self {
        Self {
            lane: Stream::new(names),
            id: id.into(),
            envelope: json!({"object":"chat.completion.chunk"}),
            partial: Vec::new(),
            passthrough: false,
        }
    }
    fn calls(&self, calls: Vec<Call>, stream: bool) -> Value {
        Value::Array(calls.into_iter().enumerate().map(|(i,c)|{
            let mut v=json!({"id":format!("call_{}_{i}",self.id),"type":"function","function":{"name":c.name,"arguments":c.arguments}});
            if stream {v["index"]=i.into();}
            v
        }).collect())
    }
    pub fn whole(&mut self, bytes: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        let Ok(mut v) = serde_json::from_slice::<Value>(bytes) else {
            return Ok(None);
        };
        if array(&v["choices"]).len() != 1 {
            return Ok(None);
        }
        let ch = &mut v["choices"][0];
        let stop = Stop::reason(Protocol::Chat, string(&ch["finish_reason"]), false);
        let m = &mut ch["message"];
        let native = !array(&m["tool_calls"]).is_empty();
        if native {
            self.lane.native();
        }
        let Some((mut prefix, calls)) = whole_text(&mut self.lane, string(&m["content"]), stop)?
        else {
            return Ok(None);
        };
        if native {
            prefix.truncate(prefix.trim_ascii_end().len());
        }
        m["content"] = if prefix.is_empty() && (native || !calls.is_empty()) {
            Value::Null
        } else {
            prefix.into()
        };
        if !calls.is_empty() {
            m["tool_calls"] = self.calls(calls, false);
            ch["finish_reason"] = "tool_calls".into();
        }
        Ok(Some(v.to_string().into_bytes()))
    }
    fn emit(&mut self, out: &mut Vec<u8>, delta: Value) {
        self.envelope["choices"] = json!([{"index":0,"delta":delta,"finish_reason":null}]);
        out.extend_from_slice(b"data: ");
        serde_json::to_writer(&mut *out, &self.envelope).expect("Chat delta");
        out.extend_from_slice(b"\n\n");
    }
    fn text(&mut self, out: &mut Vec<u8>, s: String) {
        if !s.is_empty() {
            self.emit(out, json!({"content":s}));
        }
    }
    pub fn release(&mut self, out: &mut Vec<u8>) {
        let s = self.lane.release();
        if !s.is_empty()
            && !out.is_empty()
            && !out.ends_with(b"\n\n")
            && !out.ends_with(b"\r\n\r\n")
        {
            out.extend_from_slice(b"\n\n");
        }
        self.text(out, s);
    }
    // The wire scanner streams the rest of a long Chat line once it has
    // inspected the prefix. Reassemble only a possible call. Ordinary long
    // lines, including continuation bytes, stay on the wire path.
    pub fn read(&mut self, raw: &[u8], end: bool, out: &mut Vec<u8>) -> Result<(), Error> {
        for piece in raw.split_inclusive(|b| *b == b'\n') {
            let complete = piece.ends_with(b"\n");
            if self.passthrough {
                out.extend_from_slice(piece);
                self.passthrough = !complete;
            } else if !self.partial.is_empty() {
                if self.partial.len() + piece.len() > crate::reply::LIMIT {
                    out.append(&mut self.partial);
                    out.extend_from_slice(piece);
                    self.passthrough = !complete;
                } else {
                    self.partial.extend_from_slice(piece);
                    if complete {
                        let line = std::mem::take(&mut self.partial);
                        self.line(&line, out)?;
                    }
                }
            } else if complete || end {
                self.line(piece, out)?;
            } else if piece.starts_with(b"data:")
                && (self.lane.pending() || Written::possible(piece))
                && piece.len() <= crate::reply::LIMIT
            {
                self.partial.extend_from_slice(piece);
            } else {
                self.passthrough = true;
                out.extend_from_slice(piece);
            }
        }
        if end && !self.partial.is_empty() {
            let line = std::mem::take(&mut self.partial);
            self.line(&line, out)?;
        }
        Ok(())
    }
    fn line(&mut self, line: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        let Some(data) = line.strip_prefix(b"data:") else {
            out.extend_from_slice(line);
            return Ok(());
        };
        if data.trim_ascii() == b"[DONE]" {
            self.release(out);
        }
        let Ok(mut v) = serde_json::from_slice::<Value>(data) else {
            out.extend_from_slice(line);
            return Ok(());
        };
        if array(&v["choices"]).len() != 1 {
            out.extend_from_slice(line);
            return Ok(());
        }
        let mut changed = false;
        let choice = &v["choices"][0];
        if !array(&choice["delta"]["tool_calls"]).is_empty() {
            self.lane.native();
            let held = self.lane.finish();
            self.text(out, held.text);
        }
        let finish = !string(&choice["finish_reason"]).is_empty();
        if let Some(text) = choice["delta"]["content"].as_str() {
            let prefix = self.lane.push(text.into())?;
            if prefix != text {
                changed = true;
                let delta = &mut v["choices"][0]["delta"];
                if prefix.is_empty() {
                    delta.as_object_mut().expect("content").remove("content");
                } else {
                    delta["content"] = prefix.into();
                }
            }
        }
        if self.lane.pending() {
            for key in ["id", "object", "model", "created"] {
                if let Some(val) = v.get(key) {
                    self.envelope[key] = val.clone();
                }
            }
            if finish {
                let settled = self.lane.stop(Stop::reason(
                    Protocol::Chat,
                    string(&v["choices"][0]["finish_reason"]),
                    false,
                ));
                if changed && v["choices"][0]["delta"]["content"].is_string() {
                    let prefix = v["choices"][0]["delta"]
                        .as_object_mut()
                        .expect("delta")
                        .remove("content")
                        .expect("prefix");
                    self.emit(out, json!({"content":prefix}));
                }
                self.text(out, settled.text);
                if !settled.calls.is_empty() {
                    self.emit(out, json!({"tool_calls":self.calls(settled.calls,true)}));
                    v["choices"][0]["finish_reason"] = "tool_calls".into();
                    changed = true;
                }
            }
        }
        if !changed {
            out.extend_from_slice(line);
        } else if finish
            || !v["usage"].is_null()
            || v["choices"][0]["delta"]
                .as_object()
                .is_some_and(|m| !m.is_empty())
        {
            out.extend_from_slice(b"data: ");
            serde_json::to_writer(&mut *out, &v).expect("Chat");
            out.extend_from_slice(&line[line.trim_ascii_end().len()..]);
        }
        Ok(())
    }
}

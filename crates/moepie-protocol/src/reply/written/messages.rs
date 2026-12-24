use super::*;
use crate::{Protocol, string, wire};

pub(super) struct Blocks {
    lane: Stream,
    id: String,
    next: u64,
    text: Option<u64>,
    start: Vec<u8>,
    stop: Vec<u8>,
}
impl Blocks {
    pub fn new(names: Names, id: &str) -> Self {
        Self {
            lane: Stream::new(names),
            id: id.into(),
            next: 0,
            text: None,
            start: vec![],
            stop: vec![],
        }
    }
    pub fn whole(&mut self, bytes: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        let Ok(mut v) = serde_json::from_slice::<Value>(bytes) else {
            return Ok(None);
        };
        let stop = Stop::reason(Protocol::Messages, string(&v["stop_reason"]), false);
        let Some(parts) = v.get_mut("content").and_then(Value::as_array_mut) else {
            return Ok(None);
        };
        if parts
            .iter()
            .any(|p| matches!(string(&p["type"]), "tool_use" | "server_tool_use"))
        {
            return Ok(None);
        }
        let Some(last) = parts.last_mut().filter(|p| p["type"] == "text") else {
            return Ok(None);
        };
        let Some((prefix, calls)) = whole_text(&mut self.lane, string(&last["text"]), stop)? else {
            return Ok(None);
        };
        let prefix = prefix.trim_ascii_end();
        if prefix.is_empty() {
            parts.pop();
        } else {
            last["text"] = prefix.into();
        }
        if !calls.is_empty() {
            for (i, c) in calls.into_iter().enumerate() {
                parts.push(json!({"type":"tool_use","id":format!("toolu_{}_{i}",self.id),"name":c.name,"input":c.arguments}));
            }
            v["stop_reason"] = "tool_use".into();
        }
        Ok(wire::objects(&v, Protocol::Messages))
    }
    fn close(&mut self, out: &mut Vec<u8>, text: String, force: bool) {
        if let Some(i) = self.text {
            out.append(&mut self.start);
            if !text.is_empty() {
                send(
                    out,
                    BLOCK_DELTA,
                    json!({"index":i,"delta":{"type":"text_delta","text":text}}),
                );
            }
            if !self.stop.is_empty() {
                out.append(&mut self.stop);
            } else if force {
                send(out, BLOCK_STOP, json!({"index":i}));
            }
        }
        self.text = None;
    }
    pub fn release(&mut self, out: &mut Vec<u8>) {
        let text = self.lane.release();
        self.close(out, text, false);
    }
    pub fn event(&mut self, record: &[u8], data: &[u8], out: &mut Vec<u8>) -> Result<bool, Error> {
        if data.trim_ascii() == b"[DONE]" {
            self.release(out);
            return Ok(false);
        }
        let Ok(mut v) = serde_json::from_slice::<Value>(data) else {
            return Ok(false);
        };
        let i = v["index"].as_u64().unwrap_or(0);
        match string(&v["type"]) {
            BLOCK_START => {
                self.release(out);
                self.next = self.next.max(i.saturating_add(1));
                match string(&v["content_block"]["type"]) {
                    "tool_use" | "server_tool_use" => self.lane.native(),
                    "text" => {
                        self.text = Some(i);
                        let s = string(&v["content_block"]["text"]);
                        let prefix = self.lane.push(s.into())?;
                        if prefix.is_empty() {
                            if s.is_empty() {
                                self.start.extend_from_slice(record);
                            } else {
                                v["content_block"]["text"] = "".into();
                                replace(record, &mut self.start, &v);
                            }
                            return Ok(true);
                        }
                        if prefix != s {
                            v["content_block"]["text"] = prefix.into();
                            replace(record, out, &v);
                            return Ok(true);
                        }
                    }
                    _ => (),
                }
            }
            BLOCK_DELTA if self.text == Some(i) && v["delta"]["type"] == "text_delta" => {
                let s = string(&v["delta"]["text"]);
                let prefix = self.lane.push(s.into())?;
                if prefix.is_empty() {
                    return Ok(true);
                }
                out.append(&mut self.start);
                if prefix != s {
                    v["delta"]["text"] = prefix.into();
                    replace(record, out, &v);
                    return Ok(true);
                }
            }
            BLOCK_STOP if self.text == Some(i) => {
                if self.lane.pending() {
                    self.stop = record.to_vec();
                    return Ok(true);
                }
                out.append(&mut self.start);
                self.text = None;
            }
            MESSAGE_DELTA if self.lane.pending() => {
                let reason = v["delta"]["stop_reason"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| string(&v["stop_reason"]));
                if reason.is_empty() {
                    return Ok(false);
                }
                let settled = self
                    .lane
                    .stop(Stop::reason(Protocol::Messages, reason, false));
                if !self.start.is_empty() && settled.text.is_empty() {
                    // The client has never seen this block. A call can take
                    // its index without an empty start/stop pair.
                    self.next = self.text.take().expect("pending text");
                    self.start.clear();
                    self.stop.clear();
                } else {
                    self.close(out, settled.text, !settled.calls.is_empty());
                }
                if !settled.calls.is_empty() {
                    for c in settled.calls {
                        let i = self.next;
                        self.next = i.saturating_add(1);
                        send(
                            out,
                            BLOCK_START,
                            json!({"index":i,"content_block":{"type":"tool_use","id":format!("toolu_{}_{i}",self.id),"name":c.name,"input":{}}}),
                        );
                        send(
                            out,
                            BLOCK_DELTA,
                            json!({"index":i,"delta":{"type":"input_json_delta","partial_json":c.arguments}}),
                        );
                        send(out, BLOCK_STOP, json!({"index":i}));
                    }
                    if v["delta"].is_object() {
                        v["delta"]["stop_reason"] = "tool_use".into();
                        replace(record, out, &v);
                        return Ok(true);
                    }
                }
            }
            MESSAGE_STOP => self.release(out),
            _ => (),
        }
        Ok(false)
    }
}

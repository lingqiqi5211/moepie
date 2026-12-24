//! Native Responses repeats a text part in three done events and in the
//! completed response. Keep those records together until the call is proven.
use super::*;
use crate::string;

pub(super) struct Items {
    lane: Stream,
    id: String,
    item: String,
    output: u64,
    part: usize,
    top: u64,
    done: Vec<Vec<u8>>,
    // Next sequence number actually visible to the client. A delta held
    // until completion may have to be replayed ahead of older done records.
    number: Option<u64>,
    inserted: bool,
}

fn native(item: &Value) -> bool {
    string(&item["type"]).ends_with("_call")
}

impl Items {
    pub fn new(names: Names, id: &str) -> Self {
        Self {
            lane: Stream::new(names),
            id: id.into(),
            item: String::new(),
            output: 0,
            part: 0,
            top: 0,
            done: vec![],
            number: None,
            inserted: false,
        }
    }
    fn call(&self, i: u64, c: Call) -> Value {
        json!({"type":"function_call","id":format!("fc_{}_{i}",self.id),"call_id":format!("call_{}_{i}",self.id),"name":c.name,"arguments":c.arguments,"status":"completed"})
    }
    pub fn whole(&mut self, bytes: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        let Ok(mut v) = serde_json::from_slice::<Value>(bytes) else {
            return Ok(None);
        };
        let stop = Stop::reason(Protocol::Responses, string(&v["status"]), false);
        let Some(items) = v.get_mut("output").and_then(Value::as_array_mut) else {
            return Ok(None);
        };
        let tools = items.iter().any(native);
        if tools {
            self.lane.native();
        }
        for item in items.iter_mut().rev().filter(|m| m["type"] == "message") {
            let Some(parts) = item.get_mut("content").and_then(Value::as_array_mut) else {
                continue;
            };
            for p in parts
                .iter_mut()
                .rev()
                .filter(|p| p["type"] == "output_text")
            {
                let source = string(&p["text"]);
                // Only the last text with a marker is eligible. Ordinary later
                // parts must not change quoting or code state in this one.
                if !Written::possible(source.as_bytes()) {
                    continue;
                }
                let Some((mut text, calls)) = whole_text(&mut self.lane, source, stop)? else {
                    return Ok(None);
                };
                if tools {
                    text.truncate(text.trim_ascii_end().len());
                }
                p["text"] = text.into();
                items.extend(
                    calls
                        .into_iter()
                        .enumerate()
                        .map(|(i, c)| self.call(i as u64, c)),
                );
                return Ok(Some(v.to_string().into_bytes()));
            }
        }
        Ok(None)
    }
    fn number(&mut self, v: &mut Value) {
        if let Some(n) = self.number.as_mut() {
            self.inserted = true;
            v["sequence_number"] = (*n).into();
            *n = n.saturating_add(1);
        }
    }
    fn numbered(&mut self, record: &[u8], mut v: Value, out: &mut Vec<u8>) {
        let Some(n) = v["sequence_number"].as_u64() else {
            out.extend_from_slice(record);
            return;
        };
        let next = self.number.unwrap_or(n).max(n);
        self.number = Some(next.saturating_add(1));
        if !self.inserted || next == n {
            out.extend_from_slice(record);
        } else {
            v["sequence_number"] = next.into();
            replace(record, out, &v);
        }
    }
    fn emit(&mut self, out: &mut Vec<u8>, kind: &str, mut v: Value) {
        self.number(&mut v);
        send(out, kind, v);
    }
    fn text(&mut self, out: &mut Vec<u8>, s: String) {
        if !s.is_empty() {
            self.emit(out,TEXT,json!({"item_id":self.item,"output_index":self.output,"content_index":self.part,"delta":s}));
        }
    }
    pub fn release(&mut self, out: &mut Vec<u8>) {
        let s = self.lane.release();
        self.text(out, s);
        for record in std::mem::take(&mut self.done) {
            if let Ok(v) = serde_json::from_slice(&sse::data(&record)) {
                self.numbered(&record, v, out);
            } else {
                out.extend(record);
            }
        }
    }
    fn emit_call(&mut self, out: &mut Vec<u8>, index: u64, c: Call) -> Value {
        let item = self.call(index, c);
        let mut start = item.clone();
        start["arguments"] = "".into();
        start["status"] = "in_progress".into();
        self.emit(out, ADDED, json!({"output_index":index,"item":start}));
        self.emit(
            out,
            ARGS,
            json!({"item_id":item["id"],"output_index":index,"delta":item["arguments"]}),
        );
        self.emit(out,ARGS_DONE,json!({"item_id":item["id"],"output_index":index,"call_id":item["call_id"],"arguments":item["arguments"]}));
        self.emit(out, ITEM_DONE, json!({"output_index":index,"item":item}));
        item
    }
    fn trim(&self, v: &mut Value, held: &str) {
        if let Some(text) = v.as_str().and_then(|s| s.strip_suffix(held)) {
            *v = text.into();
        }
    }
    fn trim_item(&self, item: &mut Value, held: &str) {
        if string(&item["id"]) == self.item && item["content"][self.part]["type"] == "output_text" {
            self.trim(&mut item["content"][self.part]["text"], held);
        }
    }
    fn complete(&mut self, v: &mut Value, out: &mut Vec<u8>) -> bool {
        if !v["response"].is_object() {
            self.release(out);
            return false;
        }
        if crate::array(&v["response"]["output"]).iter().any(native) {
            self.lane.native();
        }
        let held = self.lane.suffix();
        let stop = if v["type"] == INCOMPLETE {
            Stop::Limit
        } else {
            Stop::reason(Protocol::Responses, string(&v["response"]["status"]), false)
        };
        let result = self.lane.stop(stop);
        if !result.text.is_empty() {
            self.text(out, result.text);
            self.release(out);
            return false;
        }
        let mut next = self.output;
        for record in std::mem::take(&mut self.done) {
            let Ok(mut e) = serde_json::from_slice::<Value>(&sse::data(&record)) else {
                continue;
            };
            match string(&e["type"]) {
                TEXT_DONE if e["text"].is_string() => self.trim(&mut e["text"], &held),
                PART_DONE if e["part"]["text"].is_string() => {
                    self.trim(&mut e["part"]["text"], &held)
                }
                ITEM_DONE => {
                    self.trim_item(&mut e["item"], &held);
                    next = self.top;
                }
                _ => (),
            }
            self.number(&mut e);
            replace(&record, out, &e);
        }
        let response = &mut v["response"];
        if !response["output"].is_array() {
            response["output"] = json!([]);
        }
        let items = response["output"].as_array_mut().expect("output");
        for item in &mut *items {
            self.trim_item(item, &held);
        }
        // Some relays omit item.done but still include the message in the
        // final output. Never reuse that message's slot for the new call.
        next = next.max(items.len() as u64);
        for c in result.calls {
            items.push(self.emit_call(out, next, c));
            next = next.saturating_add(1);
        }
        self.number(v);
        true
    }
    pub fn event(&mut self, record: &[u8], data: &[u8], out: &mut Vec<u8>) -> Result<bool, Error> {
        let Ok(mut v) = serde_json::from_slice::<Value>(data) else {
            return Ok(false);
        };
        if let Some(n) = v["sequence_number"].as_u64() {
            self.number.get_or_insert(n);
        }
        if let Some(i) = v["output_index"].as_u64() {
            self.top = self.top.max(i.saturating_add(1));
        }
        match string(&v["type"]) {
            ADDED | ITEM_DONE if native(&v["item"]) => self.lane.native(),
            TEXT => {
                let output = v["output_index"].as_u64().unwrap_or_default();
                let part = v["content_index"].as_u64().unwrap_or_default() as usize;
                if self.output != output || self.part != part {
                    self.release(out);
                }
                self.output = output;
                self.part = part;
                self.item = string(&v["item_id"]).into();
                let s = string(&v["delta"]);
                let prefix = self.lane.push(s.into())?;
                if prefix != s {
                    if !prefix.is_empty() {
                        v["delta"] = prefix.into();
                        self.number(&mut v);
                        replace(record, out, &v);
                    }
                    return Ok(true);
                }
            }
            TEXT_DONE | PART_DONE | ITEM_DONE
                if self.lane.pending()
                    && self.done.len() < 3
                    && (v["type"] != ITEM_DONE
                        || (v["item"]["type"] == "message"
                            && string(&v["item"]["id"]) == self.item)) =>
            {
                self.done.push(record.into());
                return Ok(true);
            }
            COMPLETED | INCOMPLETE if self.lane.pending() => {
                if self.complete(&mut v, out) {
                    replace(record, out, &v);
                    return Ok(true);
                }
            }
            FAILED | "error" => self.release(out),
            _ => (),
        }
        self.numbered(record, v, out);
        Ok(true)
    }
}

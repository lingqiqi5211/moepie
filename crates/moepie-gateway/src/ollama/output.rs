//! The input here is already Chat. Shared SSE framing retains incomplete
//! records across chunks. Only the Ollama-specific projection lives here.
use super::{Mode, input::Request};
use axum::{
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use moepie_core::clock::Timestamp;
use moepie_protocol::{
    array,
    reply::{Error, LIMIT},
    sse::{self, Frames},
    string,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default)]
struct Tool {
    id: String,
    name: String,
    args: String,
}
impl Tool {
    fn value(&self, i: u64) -> Value {
        let id = if self.id.is_empty() {
            format!("call_{i}")
        } else {
            self.id.clone()
        };
        let args = self.args.trim();
        let v = if args.is_empty() {
            json!({})
        } else {
            serde_json::from_str(args).unwrap_or_else(|_| json!(args))
        };
        json!({"id":id,"function":{"index":i,"name":self.name,"arguments":v}})
    }
}
struct Output {
    model: String,
    mode: Mode,
    stream: bool,
    restricted: bool,
    suppress: bool,
    start: Timestamp,
    first: Option<Timestamp>,
    text: String,
    thinking: String,
    calls: BTreeMap<u64, Tool>,
    reason: &'static str,
    prompt: i64,
    tokens: i64,
    done: bool,
    retained: usize,
}
pub struct Writer {
    frames: Frames,
    out: Output,
}
fn line(out: &mut Vec<u8>, v: Value) {
    serde_json::to_writer(&mut *out, &v).expect("JSON");
    out.push(b'\n');
}
impl Writer {
    pub(super) fn new(req: &Request, mode: Mode, start: Timestamp, restricted: bool) -> Self {
        Self {
            frames: Frames::default(),
            out: Output {
                model: req.model.clone(),
                mode,
                restricted,
                stream: req.stream.unwrap_or(true),
                suppress: req.think == false,
                start,
                first: None,
                text: String::new(),
                thinking: String::new(),
                calls: BTreeMap::new(),
                reason: "stop",
                prompt: 0,
                tokens: 0,
                done: false,
                retained: 0,
            },
        }
    }
    pub fn content_type(&self) -> &'static str {
        if self.out.stream {
            "application/x-ndjson"
        } else {
            "application/json"
        }
    }
    pub(super) fn loaded(&self, now: Timestamp) -> Response {
        let mut row = self.out.part(now, "", "");
        row["done"] = json!(true);
        row["done_reason"] = json!("load");
        let mut body = vec![];
        line(&mut body, row);
        // The reference calls writeJSON last even for a streaming load.
        ([("content-type", "application/json")], body).into_response()
    }
    /// Only forward known retry metadata. Never reflect a raw upstream body.
    pub fn failure(
        status: StatusCode,
        headers: &HeaderMap,
        message: &str,
        restricted: bool,
    ) -> Response {
        if restricted && matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) {
            return super::error(StatusCode::NOT_FOUND, "model not found");
        }
        let mut r = super::error(status, message);
        for k in ["retry-after", "x-should-retry", "x-magpie-limit-reset"] {
            let Some(v) = headers.get(k) else { continue };
            let Ok(s) = v.to_str() else { continue };
            let valid = match k {
                "retry-after" => s.parse::<u64>().is_ok() || httpdate::parse_http_date(s).is_ok(),
                "x-should-retry" => matches!(s, "true" | "false"),
                _ => s.parse::<Timestamp>().is_ok(),
            };
            if valid {
                r.headers_mut().insert(k, v.clone());
            }
        }
        r
    }
    pub fn push(&mut self, chunk: &[u8], now: Timestamp) -> Result<Vec<u8>, Error> {
        self.records(Some(chunk), now)
    }
    fn records(&mut self, chunk: Option<&[u8]>, now: Timestamp) -> Result<Vec<u8>, Error> {
        let mut lines = vec![];
        let out = &mut self.out;
        if !out.done {
            self.frames.read(chunk, |record| {
                let event = sse::event(record, sse::Format::Lines);
                if event.name.is_some_and(|s| s.trim() == "error") {
                    let error = serde_json::from_slice(&event.data).unwrap_or(Value::Null);
                    out.error(&error, &mut lines);
                    return Ok(true);
                }
                // Some Chat writers put consecutive data lines in one record.
                // Each is a complete delta in the reference Ollama adapter.
                for raw in event.data.split(|&b| b == b'\n') {
                    let data = raw.trim_ascii();
                    if !data.is_empty() && data != b"[DONE]" {
                        out.chunk(data, now, &mut lines)?;
                        if out.done {
                            break;
                        }
                    }
                }
                Ok(out.done)
            })?;
        }
        Ok(lines)
    }
    /// Flush a partial last event at EOF and emit at most one terminal row.
    pub fn finish(mut self, now: Timestamp) -> Result<Vec<u8>, Error> {
        let mut lines = self.records(None, now)?;
        self.out.finish(now, &mut lines);
        Ok(lines)
    }
    pub fn whole(mut self, body: &[u8], now: Timestamp) -> Result<Vec<u8>, Error> {
        if body.len() > LIMIT {
            return Err(Error::Limit);
        }
        let mut lines = vec![];
        self.out.chunk(body, now, &mut lines)?;
        self.out.finish(now, &mut lines);
        Ok(lines)
    }
}
impl Output {
    fn part(&self, now: Timestamp, text: &str, think: &str) -> Value {
        let mut v = json!({"model":self.model,"created_at":now.to_string(),"done":false});
        let holder = match self.mode {
            Mode::Generate => {
                v["response"] = json!(text);
                &mut v
            }
            Mode::Chat => {
                v["message"] = json!({"role":"assistant","content":text});
                &mut v["message"]
            }
        };
        if !think.is_empty() {
            holder["thinking"] = json!(think)
        }
        v
    }
    fn tool(&mut self, tc: &Value) -> Result<(), Error> {
        let i = match tc.get("index") {
            None => self
                .calls
                .last_key_value()
                .map_or(0, |(i, _)| i.saturating_add(1)),
            Some(Value::Null) => 0,
            Some(v) => v.as_u64().ok_or(Error::Limit)?,
        };
        if self.calls.len() >= 4096 && !self.calls.contains_key(&i) {
            return Err(Error::Limit);
        }
        let t = self.calls.entry(i).or_default();
        let f = &tc["function"];
        let id = string(&tc["id"]);
        let name = string(&f["name"]);
        if !id.is_empty() {
            t.id = id.into()
        }
        if !name.is_empty() {
            t.name = name.into()
        }
        match &f["arguments"] {
            Value::Null => {}
            Value::String(s) => t.args.push_str(s),
            v => t.args.push_str(&v.to_string()),
        }
        Ok(())
    }
    fn error(&mut self, value: &Value, lines: &mut Vec<u8>) {
        let msg = [
            &value["error"]["message"],
            &value["message"],
            &value["error"],
        ]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|s| !self.restricted && !s.is_empty())
        .unwrap_or("chat request failed");
        line(lines, json!({"error":msg}));
        self.done = true;
    }
    fn chunk(&mut self, bytes: &[u8], now: Timestamp, lines: &mut Vec<u8>) -> Result<(), Error> {
        let Ok(c) = serde_json::from_slice::<Value>(bytes) else {
            return Ok(());
        };
        if !c["error"].is_null() {
            self.error(&c, lines);
            return Ok(());
        }
        if c["usage"].is_object() {
            self.prompt = c["usage"]["prompt_tokens"].as_i64().unwrap_or_default();
            self.tokens = c["usage"]["completion_tokens"].as_i64().unwrap_or_default()
        }
        let ch = &c["choices"][0];
        let msg = ch.get("delta").unwrap_or(&ch["message"]);
        let text = string(&msg["content"]);
        let mut think = string(&msg["reasoning_content"]);
        if think.is_empty() {
            think = string(&msg["reasoning"])
        }
        if self.suppress {
            think = ""
        }
        if !self.stream || !array(&msg["tool_calls"]).is_empty() {
            self.retained = self.retained.saturating_add(bytes.len());
            if self.retained > LIMIT {
                return Err(Error::Limit);
            }
        }
        for tool in array(&msg["tool_calls"]) {
            self.tool(tool)?
        }
        if let Some(reason) = ch["finish_reason"].as_str().filter(|s| !s.is_empty()) {
            self.reason = if reason == "length" { "length" } else { "stop" };
        }
        if !text.is_empty() || !think.is_empty() {
            self.first.get_or_insert(now);
            if self.stream {
                line(lines, self.part(now, text, think))
            } else {
                self.text.push_str(text);
                self.thinking.push_str(think)
            }
        }
        Ok(())
    }
    fn finish(self, now: Timestamp, lines: &mut Vec<u8>) {
        if self.done {
            return;
        }
        let mut row = self.part(now, &self.text, &self.thinking);
        let calls: Vec<_> = self
            .calls
            .iter()
            .filter(|(_, t)| !t.name.is_empty())
            .map(|(i, t)| t.value(*i))
            .collect();
        if !calls.is_empty() && self.mode == Mode::Chat {
            row["message"]["tool_calls"] = Value::Array(calls);
            if self.stream {
                line(lines, row);
                row = self.part(now, "", "")
            }
        }
        let ns = |t: Timestamp| {
            (t.as_nanosecond() - self.start.as_nanosecond()).clamp(0, i64::MAX as i128) as i64
        };
        let total = ns(now);
        let first = ns(self.first.unwrap_or(now)).min(total);
        row["done"] = json!(true);
        row["done_reason"] = json!(self.reason);
        row["total_duration"] = json!(total);
        row["load_duration"] = json!(0);
        row["prompt_eval_count"] = json!(self.prompt);
        row["prompt_eval_duration"] = json!(first);
        row["eval_count"] = json!(self.tokens);
        row["eval_duration"] = json!(total - first);
        line(lines, row)
    }
}

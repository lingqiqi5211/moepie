//! The client already received SSE headers. Preserve provider fields when a
//! streaming request gets a native JSON reply instead of a sequence of events.
use super::{Failed, Protocol, splice::Join};
use serde_json::{Value, json};
use std::io::{self, Write};

type Result<T> = std::result::Result<T, Failed>;

/// Borrow large fields so successful output never enters error-text matching.
pub(super) fn metadata(
    b: &[u8],
    wire: Protocol,
    counts: &mut moepie_protocol::reply::UsageAccumulator,
) -> Option<bool> {
    use serde_json::value::RawValue;
    #[derive(serde::Deserialize)]
    struct Envelope<'a> {
        #[serde(borrow)]
        usage: Option<&'a RawValue>,
        #[serde(rename = "usageMetadata", borrow)]
        gemini: Option<&'a RawValue>,
        #[serde(borrow)]
        error: Option<&'a RawValue>,
        #[serde(borrow)]
        status: Option<&'a RawValue>,
        #[serde(borrow)]
        stop_reason: Option<&'a RawValue>,
        #[serde(borrow, rename = "promptFeedback")]
        feedback: Option<&'a RawValue>,
    }
    let env: Envelope = serde_json::from_slice(b).ok()?;
    if let Some(c) = env.usage.or(env.gemini)
        && let Ok(v) = serde_json::from_str(c.get())
    {
        counts.update(wire, &v);
    }
    Some(
        env.error.is_some()
            || env
                .status
                .is_some_and(|s| matches!(s.get(), "\"failed\"" | "\"incomplete\""))
            || env.stop_reason.is_some_and(|s| s.get() == "\"refusal\"")
            || env
                .feedback
                .is_some_and(|s| s.get().contains("\"blockReason\"")),
    )
}
struct Stream<'a> {
    out: Vec<u8>,
    limit: usize,
    seq: u64,
    join: &'a mut Join,
}
impl Write for Stream<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if b.len() > self.limit.saturating_sub(self.out.len()) {
            return Err(io::Error::other("reply limit"));
        }
        self.out.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn fields(v: &mut Value) -> Result<&mut serde_json::Map<String, Value>> {
    v.as_object_mut().ok_or(Failed::StreamError)
}
fn items(v: &Value) -> Result<&Vec<Value>> {
    v.as_array().ok_or(Failed::StreamError)
}
fn rows(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

pub(super) fn encode(
    protocol: Protocol,
    b: &[u8],
    limit: usize,
    join: &mut Join,
) -> Result<Vec<u8>> {
    let v: Value = serde_json::from_slice(b).map_err(|_| Failed::StreamError)?;
    let mut stream = Stream {
        out: Vec::new(),
        limit,
        seq: 0,
        join,
    };
    match protocol {
        Protocol::Chat => stream.chat(&v)?,
        Protocol::Messages if v["type"] == "message" => stream.messages(&v)?,
        Protocol::Responses if v["object"] == "response" => stream.responses(&v)?,
        _ => return Err(Failed::StreamError),
    }
    Ok(stream.out)
}
impl Stream<'_> {
    fn push(&mut self, b: &[u8]) -> Result<()> {
        self.write_all(b).map_err(|_| Failed::Limit)
    }
    fn send(&mut self, kind: &str, mut v: Value) -> Result<()> {
        let at = self.out.len();
        if !kind.is_empty() {
            v["type"] = kind.into();
            if kind.starts_with("response.") {
                v["sequence_number"] = self.seq.into();
                self.seq += 1;
            }
            self.push(b"event: ")?;
            self.push(kind.as_bytes())?;
            self.push(b"\n")?;
        }
        self.push(b"data: ")?;
        serde_json::to_writer(&mut *self, &v).map_err(|_| Failed::Limit)?;
        self.push(b"\n\n")?;
        if self.join.continuing() {
            let b = self.out.split_off(at);
            let bytes = self.join.record(kind, &v, b.into());
            self.push(&bytes)?;
        }
        Ok(())
    }
    fn chat(&mut self, v: &Value) -> Result<()> {
        let choices = items(&v["choices"])?;
        if choices.is_empty() {
            return Err(Failed::StreamError);
        }
        let mut chunk = json!({"object":"chat.completion.chunk"});
        for k in [
            "id",
            "created",
            "model",
            "system_fingerprint",
            "service_tier",
        ] {
            if let Some(x) = v.get(k) {
                chunk[k] = x.clone();
            }
        }
        let mut deltas = Vec::new();
        let mut ends = Vec::new();
        for (i, c) in choices.iter().enumerate() {
            let mut d = c["message"].clone();
            fields(&mut d)?;
            let index = c.get("index").cloned().unwrap_or(i.into());
            let mut finish = c["finish_reason"].clone();
            if let Some(calls) = d["tool_calls"].as_array_mut().filter(|a| !a.is_empty()) {
                let initial = calls.len();
                calls.retain(|call| call["function"]["name"].is_string());
                let dropped = calls.len() < initial;
                for (n, call) in calls.iter_mut().enumerate() {
                    if dropped || call.get("index").is_none() {
                        call["index"] = n.into();
                    }
                }
                if calls.is_empty() {
                    fields(&mut d)?.remove("tool_calls");
                    if finish == "tool_calls" {
                        finish = "stop".into();
                    }
                }
            }
            let mut delta = json!({"index":index,"delta":d,"finish_reason":null});
            if let Some(x) = c.get("logprobs") {
                delta["logprobs"] = x.clone();
            }
            deltas.push(delta);
            ends.push(json!({"index":index,"delta":{},"finish_reason":finish}));
        }
        chunk["choices"] = deltas.into();
        self.send("", chunk.clone())?;
        chunk["choices"] = ends.into();
        if let Some(u) = v.get("usage") {
            chunk["usage"] = u.clone();
        }
        self.send("", chunk)?;
        self.push(b"data: [DONE]\n\n")
    }
    fn messages(&mut self, v: &Value) -> Result<()> {
        let blocks = items(&v["content"])?;
        let mut start = v.clone();
        start["content"] = json!([]);
        start["stop_reason"] = Value::Null;
        start["stop_sequence"] = Value::Null;
        fields(&mut start)?.remove("safeguard_results");
        if start["usage"].is_object() {
            start["usage"]["output_tokens"] = 0.into();
        }
        self.send("message_start", json!({"message":start}))?;
        for (i, b) in blocks.iter().enumerate() {
            let mut head = b.clone();
            fields(&mut head)?;
            let delta = match b["type"].as_str().unwrap_or_default() {
                "text" => {
                    head["text"] = "".into();
                    if b.get("citations").is_some() {
                        head["citations"] = json!([]);
                    }
                    Some(json!({"type":"text_delta","text":b["text"]}))
                }
                "thinking" => {
                    head["thinking"] = "".into();
                    head["signature"] = "".into();
                    Some(json!({"type":"thinking_delta","thinking":b["thinking"]}))
                }
                "tool_use" | "server_tool_use" | "mcp_tool_use" => {
                    head["input"] = json!({});
                    Some(
                        json!({"type":"input_json_delta","partial_json":b.get("input").map_or_else(||"{}".to_owned(),Value::to_string)}),
                    )
                }
                _ => None,
            };
            self.send(
                "content_block_start",
                json!({"index":i,"content_block":head}),
            )?;
            if b["type"] == "text" {
                for cite in rows(&b["citations"]) {
                    self.send(
                        "content_block_delta",
                        json!({"index":i,"delta":{"type":"citations_delta","citation":cite}}),
                    )?;
                }
            }
            if let Some(d) = delta {
                self.send("content_block_delta", json!({"index":i,"delta":d}))?;
            }
            if b["type"] == "thinking" && b["signature"].as_str().is_some_and(|s| !s.is_empty()) {
                self.send("content_block_delta",json!({"index":i,"delta":{"type":"signature_delta","signature":b["signature"]}}))?;
            }
            self.send("content_block_stop", json!({"index":i}))?;
        }
        let mut stop = json!({"stop_reason":v["stop_reason"],"stop_sequence":v["stop_sequence"],"stop_details":v["stop_details"]});
        for k in ["container", "safeguard_results"] {
            if let Some(value) = v.get(k) {
                stop[k] = value.clone();
            }
        }
        let mut end = json!({"delta":stop});
        if v["usage"].is_object() {
            end["usage"] = v["usage"].clone();
        }
        self.send("message_delta", end)?;
        self.send("message_stop", json!({}))
    }
    fn responses(&mut self, v: &Value) -> Result<()> {
        let output = items(&v["output"])?;
        let mut start = v.clone();
        start["status"] = "in_progress".into();
        start["output"] = json!([]);
        for k in ["usage", "incomplete_details", "error", "completed_at"] {
            fields(&mut start)?.remove(k);
        }
        for kind in ["response.created", "response.in_progress"] {
            self.send(kind, json!({"response":start}))?;
        }
        for (i, item) in output.iter().enumerate() {
            let mut added = item.clone();
            fields(&mut added)?;
            if added.get("status").is_some() {
                added["status"] = "in_progress".into();
            }
            let kind = item["type"].as_str().unwrap_or_default();
            let call =
                kind == "function_call" && item["id"].as_str().is_some_and(|s| !s.is_empty());
            match kind {
                "message" => added["content"] = json!([]),
                "reasoning" => added["summary"] = json!([]),
                "function_call" if call => added["arguments"] = "".into(),
                "function_call" => added = item.clone(),
                _ => (),
            }
            self.send(
                "response.output_item.added",
                json!({"output_index":i,"item":added}),
            )?;
            if call {
                self.send(
                    "response.function_call_arguments.delta",
                    json!({"item_id":item["id"],"output_index":i,"delta":item["arguments"]}),
                )?;
                self.send(
                    "response.function_call_arguments.done",
                    json!({"item_id":item["id"],"output_index":i,"arguments":item["arguments"]}),
                )?;
            }
            if matches!(kind, "message" | "reasoning") {
                let summary = kind == "reasoning";
                for (j, part) in rows(&item[if summary { "summary" } else { "content" }])
                    .iter()
                    .enumerate()
                {
                    self.part(i, j, item, part, summary)?;
                }
            }
            self.send(
                "response.output_item.done",
                json!({"output_index":i,"item":item}),
            )?;
        }
        let end = match v["status"].as_str() {
            Some("incomplete") => "response.incomplete",
            Some("failed") => "response.failed",
            _ => "response.completed",
        };
        self.send(end, json!({"response":v}))
    }
    fn part(
        &mut self,
        i: usize,
        j: usize,
        item: &Value,
        part: &Value,
        summary: bool,
    ) -> Result<()> {
        let mut ids = json!({"output_index":i});
        if let Some(id) = item.get("id") {
            ids["item_id"] = id.clone();
        }
        ids[if summary {
            "summary_index"
        } else {
            "content_index"
        }] = j.into();
        let mut send = |kind: &str, mut v: Value| {
            fields(&mut v)?.extend(fields(&mut ids)?.clone());
            self.send(kind, v)
        };
        let group = if summary {
            "reasoning_summary_part"
        } else {
            "content_part"
        };
        let (head, ty, key) = if summary {
            (
                json!({"type":"summary_text","text":""}),
                "reasoning_summary_text",
                "text",
            )
        } else if part["type"] == "output_text" {
            (
                json!({"type":"output_text","text":"","annotations":[]}),
                "output_text",
                "text",
            )
        } else if part["type"] == "refusal" {
            (json!({"type":"refusal","refusal":""}), "refusal", "refusal")
        } else {
            (part.clone(), "", "")
        };
        send(&format!("response.{group}.added"), json!({"part":head}))?;
        if !ty.is_empty() {
            let mut delta = json!({"delta":part[key]});
            if ty == "output_text" {
                delta["logprobs"] = json!([]);
            }
            send(&format!("response.{ty}.delta"), delta)?;
            if ty == "output_text" {
                for (k, a) in rows(&part["annotations"]).iter().enumerate() {
                    send(
                        "response.output_text.annotation.added",
                        json!({"annotation_index":k,"annotation":a}),
                    )?;
                }
            }
            send(&format!("response.{ty}.done"), json!({(key):part[key]}))?;
        }
        send(&format!("response.{group}.done"), json!({"part":part}))
    }
}

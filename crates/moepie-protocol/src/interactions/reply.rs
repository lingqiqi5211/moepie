//! Read the Gemini handler's output. Streams retain just the open step's
//! kind and index. Whole responses collect the same steps with raw arguments.
use super::{Request, nonempty};
use crate::{
    Protocol, array, gemini,
    reply::{Error, LIMIT},
    sse, string, wire,
};
use serde::Serialize;
use serde_json::{Value, json, value::RawValue};

#[derive(PartialEq, Eq, Clone, Copy)]
enum Open {
    Output,
    Thought,
    Signed,
    Call,
}

#[derive(Serialize)]
struct Step {
    #[serde(flatten)]
    fields: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    arguments: Option<Box<RawValue>>,
}

#[derive(Serialize)]
struct Whole<'a> {
    #[serde(flatten)]
    fields: Value,
    steps: &'a [Step],
}

pub struct Reply {
    frames: sse::Frames,
    state: State,
}
struct State {
    model: String,
    created: String,
    id: String,
    stream: bool,
    summaries: bool,
    failed: bool,
    steps: Vec<Step>,
    open: Option<Open>,
    index: usize,
    calls: bool,
    reason: String,
    usage: Value,
}

fn event(out: &mut Vec<u8>, typ: &str, mut data: Value) {
    data["event_type"] = typ.into();
    out.extend_from_slice(b"event: ");
    out.extend_from_slice(typ.as_bytes());
    out.extend_from_slice(b"\ndata: ");
    serde_json::to_writer(&mut *out, &data).expect("Interactions event");
    out.extend_from_slice(b"\n\n");
}

impl Reply {
    pub fn new(req: &Request, created: String, id: String) -> Self {
        Self {
            frames: Default::default(),
            state: State {
                model: req.model.clone(),
                created,
                id,
                stream: req.stream,
                summaries: req.summaries,
                failed: false,
                steps: Vec::new(),
                open: None,
                index: 0,
                calls: false,
                reason: String::new(),
                usage: Value::Null,
            },
        }
    }
    pub fn begin(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let s = &self.state;
        event(
            &mut out,
            "interaction.created",
            json!({"interaction":{"object":"interaction","model":s.model,"status":"in_progress","created":s.created}}),
        );
        event(
            &mut out,
            "interaction.status_update",
            json!({"status":"in_progress"}),
        );
        out
    }
    pub fn failed(&self) -> bool {
        self.state.failed
    }
    pub fn fail(&mut self, out: &mut Vec<u8>, msg: &str) {
        self.state.fail(out, "UNAVAILABLE", msg);
    }
    pub fn read(&mut self, chunk: Option<&[u8]>, out: &mut Vec<u8>) -> Result<(), Error> {
        let s = &mut self.state;
        self.frames.read(chunk, |rec| {
            let data = sse::data(rec);
            if !data.is_empty() && data.trim_ascii() != b"[DONE]" {
                s.chunk(&data, out)?;
            }
            Ok(s.failed)
        })
    }
    pub fn json(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        if data.len() > LIMIT {
            return Err(Error::Limit);
        }
        if data.trim_ascii_start().first() == Some(&b'[') {
            let items: Vec<&RawValue> = serde_json::from_slice(data).map_err(|_| Error::Invalid)?;
            for v in items {
                self.state.chunk(v.get().as_bytes(), out)?;
            }
        } else {
            self.state.chunk(data, out)?;
        }
        Ok(())
    }
    pub fn finish(&mut self, updated: &str, out: &mut Vec<u8>) {
        let s = &mut self.state;
        if s.failed {
            return;
        }
        s.stop(out);
        let status = match s.reason.to_ascii_uppercase().as_str() {
            "" | "STOP" | "FINISH_REASON_UNSPECIFIED" if s.calls => "requires_action",
            "" | "STOP" | "FINISH_REASON_UNSPECIFIED" => "completed",
            "MAX_TOKENS" => "incomplete",
            _ => "failed",
        };
        let mut fields = json!({"object":"interaction","model":s.model,"created":s.created,"updated":updated,"status":status,"role":"model","usage":usage(&s.usage)});
        if status == "failed" {
            fields["errors"] =
                json!([{"code":s.reason,"message":format!("the model stopped: {}",s.reason)}]);
        }
        if s.stream {
            event(out, "interaction.completed", json!({"interaction":fields}));
            out.extend_from_slice(b"event: done\ndata: [DONE]\n\n");
        } else {
            serde_json::to_writer(
                out,
                &Whole {
                    fields,
                    steps: &s.steps,
                },
            )
            .expect("Interactions reply");
        }
    }
}

impl State {
    fn start(&mut self, out: &mut Vec<u8>, kind: Open, fields: Value) {
        self.stop(out);
        self.open = Some(kind);
        if self.stream {
            event(out, "step.start", json!({"index":self.index,"step":fields}));
        } else {
            self.steps.push(Step {
                fields,
                arguments: None,
            });
        }
    }
    fn stop(&mut self, out: &mut Vec<u8>) {
        if self.open.take().is_some() {
            if self.stream {
                event(out, "step.stop", json!({"index":self.index}));
            }
            self.index += 1;
        }
    }
    fn fail(&mut self, out: &mut Vec<u8>, code: &str, msg: &str) {
        if self.failed {
            return;
        }
        self.stop(out);
        self.failed = true;
        if self.stream {
            event(out, "error", json!({"error":{"code":code,"message":msg}}));
        }
    }
    fn chunk(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
        if self.failed {
            return Ok(());
        }
        let v = wire::parse(data, Protocol::Gemini).map_err(|_| Error::Invalid)?;
        if let Some(e) = v.get("error") {
            let status = nonempty(&e["status"]).unwrap_or("UNAVAILABLE");
            self.fail(out, status, string(&e["message"]));
            return Ok(());
        }
        let v = v.get("response").filter(|x| x.is_object()).unwrap_or(&v);
        let candidate = &v["candidates"][0];
        for p in array(&candidate["content"]["parts"]) {
            self.part(p, out);
        }
        if let Some(r) = nonempty(&candidate["finishReason"]) {
            self.reason = r.into();
        }
        if v["usageMetadata"].is_object() {
            self.usage = v["usageMetadata"].clone();
        }
        Ok(())
    }
    fn part(&mut self, p: &Value, out: &mut Vec<u8>) {
        let sig = nonempty(&p["thoughtSignature"]);
        if let Some(fc) = p.get("functionCall") {
            let id = nonempty(&fc["id"])
                .map(str::to_owned)
                .unwrap_or_else(|| format!("call_{}_{}", self.id, self.index));
            let mut fields = json!({"type":"function_call","id":id,"name":string(&fc["name"])});
            if let Some(sig) = sig {
                fields["signature"] = sig.into();
            }
            if self.stream {
                fields["arguments"] = json!({});
            }
            self.start(out, Open::Call, fields);
            let args = nonempty(&fc["args"]).unwrap_or("{}");
            self.delta(out, json!({"type":"arguments_delta","arguments":args}));
            self.stop(out);
            self.calls = true;
            return;
        }
        if p["thought"] == true {
            if self.summaries
                && let Some(text) = nonempty(&p["text"])
            {
                self.thought(out);
                self.delta(
                    out,
                    json!({"type":"thought_summary","content":{"type":"text","text":text}}),
                );
            }
        } else {
            let content = if let Some(d) = p.get("inlineData") {
                Some(
                    json!({"type":"image","data":string(&d["data"]),"mime_type":string(&d["mimeType"])}),
                )
            } else if let Some(d) = p.get("fileData") {
                Some(
                    json!({"type":"image","uri":string(&d["fileUri"]),"mime_type":string(&d["mimeType"])}),
                )
            } else {
                gemini::code(p)
                    .or_else(|| nonempty(&p["text"]).map(str::to_owned))
                    .map(|t| json!({"type":"text","text":t}))
            };
            if let Some(content) = content {
                if self.open != Some(Open::Output) {
                    self.start(out, Open::Output, json!({"type":"model_output"}));
                }
                self.delta(out, content);
            }
        }
        if let Some(sig) = sig {
            self.thought(out);
            self.delta(out, json!({"type":"thought_signature","signature":sig}));
            self.open = Some(Open::Signed);
        }
    }
    fn thought(&mut self, out: &mut Vec<u8>) {
        if self.open != Some(Open::Thought) {
            self.start(out, Open::Thought, json!({"type":"thought"}));
        }
    }
    fn delta(&mut self, out: &mut Vec<u8>, mut d: Value) {
        if self.stream {
            event(out, "step.delta", json!({"index":self.index,"delta":d}));
            return;
        }
        let s = &mut self.steps[self.index];
        match string(&d["type"]) {
            "arguments_delta" => {
                let raw = string(&d["arguments"]);
                s.arguments = Some(
                    serde_json::from_str::<Box<RawValue>>(raw)
                        .ok()
                        .filter(|_| raw.trim_start().starts_with('{'))
                        .unwrap_or_else(|| {
                            RawValue::from_string("{}".into()).expect("empty object")
                        }),
                );
            }
            "thought_signature" => s.fields["signature"] = d["signature"].take(),
            typ => {
                let key = if typ == "thought_summary" {
                    d = d["content"].take();
                    "summary"
                } else {
                    "content"
                };
                if !s.fields[key].is_array() {
                    s.fields[key] = json!([]);
                }
                let items = s.fields[key].as_array_mut().expect("step list");
                if d["type"] == "text"
                    && let Some(Value::String(prev)) =
                        items.last_mut().and_then(|i| i.get_mut("text"))
                {
                    prev.push_str(string(&d["text"]));
                } else {
                    if d["type"] == "image"
                        && let Some(img) = d.as_object_mut()
                    {
                        img.retain(|_, v| v != "");
                    }
                    items.push(d);
                }
            }
        }
    }
}
fn usage(u: &Value) -> Value {
    let n = |k: &str| u[k].as_u64().unwrap_or_default();
    let (input, output, thought, tool) = (
        n("promptTokenCount"),
        n("candidatesTokenCount"),
        n("thoughtsTokenCount"),
        n("toolUsePromptTokenCount"),
    );
    let mut total = n("totalTokenCount");
    if total == 0 {
        total = input
            .saturating_add(output)
            .saturating_add(thought)
            .saturating_add(tool);
    }
    json!({"total_input_tokens":input,"total_output_tokens":output,"total_thought_tokens":thought,"total_tool_use_tokens":tool,"total_cached_tokens":n("cachedContentTokenCount"),"total_tokens":total})
}

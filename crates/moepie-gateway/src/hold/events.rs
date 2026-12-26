//! Facts about one complete record. Error codes and safety decisions stay in core.
use super::{Failed, HoldRules, Protocol};
use moepie_core::outage::{Fault, event_fault};
use moepie_protocol::{array as rows, reply::UsageAccumulator, sse, string as s};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Content {
    pub text: bool,
    pub thought: bool,
    pub tool: bool,
    pub hidden: bool,
    pub thinking: bool,
    pub visible: bool,
    pub stop: bool,
    pub terminal: bool,
    pub words: String,
    pub thoughts: String,
}

pub(super) struct Seen {
    pub visible: bool,
    pub thinking: bool,
}

pub(super) struct Event {
    pub value: Value,
    pub has_data: bool,
    pub truncated: bool,
    pub kind: String,
    pub content: Content,
    pub fault: Option<Fault>,
    pub empty: bool,
    pub incomplete: bool,
}

fn filled(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::String(t) => !t.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => true,
    }
}

pub(super) fn counters(p: Protocol, v: &Value, u: &mut UsageAccumulator) {
    let fields = match p {
        Protocol::Messages => [&v["message"]["usage"], &v["usage"]],
        Protocol::Gemini => [&v["response"]["usageMetadata"], &v["usageMetadata"]],
        Protocol::Responses => [&v["response"]["usage"], &v["usage"]],
        Protocol::Chat => [&Value::Null, &v["usage"]],
    };
    for f in fields {
        if f.is_object() {
            u.update(p, f);
        }
    }
}

impl Event {
    pub fn read(raw: &[u8], r: &HoldRules, usage: &mut UsageAccumulator, prior: bool) -> Self {
        let sse::Event { name, data } = sse::event(raw, sse::Format::Joined);
        let parsed = serde_json::from_slice::<Value>(&data);
        let opaque = parsed.is_err() && !data.is_empty();
        let truncated = opaque
            && data.as_ref() != b"[DONE]"
            && (parsed.as_ref().is_err_and(serde_json::Error::is_eof)
                || b"[DONE]".starts_with(data.as_ref()));
        let v = parsed.unwrap_or_default();
        let kind = v["type"]
            .as_str()
            .filter(|t| !t.is_empty())
            .or(name)
            .unwrap_or_default();
        let kind = if matches!(name, Some("error" | "response.failed")) {
            name.unwrap_or_default()
        } else if matches!(r.protocol, Protocol::Chat | Protocol::Gemini)
            && !matches!(kind, "error" | "response.failed")
        {
            ""
        } else {
            kind
        };
        counters(r.protocol, &v, usage);
        let mut c = Content::default();
        if data.as_ref() == b"[DONE]" {
            c.terminal = matches!(r.protocol, Protocol::Chat | Protocol::Messages);
            c.stop = c.terminal;
        } else if opaque {
            c.visible = true;
        } else {
            c.inspect(kind, &v);
        }
        let response = &v["response"];
        let incomplete = kind == "response.incomplete"
            || kind == "response.completed" && response["status"] == "incomplete";
        let empty = c.stop
            && !c.visible
            && !c.thinking
            && match kind {
                "message_delta" => Fault::empty(&v["delta"]),
                "response.completed" => response["status"] == "completed",
                "" => Fault::empty(&v),
                _ => false,
            };
        // Ordinary deltas have no fault fields. Never ask core to scan accumulated output.
        let fault = if opaque {
            event_fault(r.vendor, name, &data)
        } else if c.stop
            || matches!(kind, "error" | "response.failed")
            || ["error", "code", "message", "detail", "promptFeedback"]
                .iter()
                .any(|k| v.get(k).is_some())
        {
            Fault::event(r.vendor, name, &data, &v, prior)
        } else {
            None
        };
        Self {
            has_data: !data.is_empty(),
            truncated,
            kind: kind.to_owned(),
            value: v,
            content: c,
            fault,
            empty,
            incomplete,
        }
    }
    // With no fallback the codec owns empty completions and safety stops.
    // It turns them into protocol-specific endings, including in-band errors.
    pub fn codec_stop(&self, problem: Option<Failed>) -> bool {
        if matches!(self.kind.as_str(), "error" | "response.failed")
            || !self.value["response"]["error"].is_null()
            || !self.value["error"].is_null()
        {
            return false;
        }
        match problem {
            Some(Failed::Refused) => {
                self.content.stop || self.value["promptFeedback"]["blockReason"].is_string()
            }
            Some(Failed::StreamError) => self.kind == "response.completed" && self.empty,
            _ => false,
        }
    }

    pub fn problem(&self, r: &HoldRules, seen: Seen) -> Option<Failed> {
        let Seen { visible, thinking } = seen;
        if let Some(f) = &self.fault {
            if f.refusal.is_none() {
                return Some(Failed::StreamError);
            }
            if !visible
                || matches!(self.kind.as_str(), "error" | "response.failed")
                || !self.value["error"].is_null()
            {
                return Some(Failed::Refused);
            }
        }
        if self.empty && !visible && !thinking && r.empty_fails && !r.last {
            return Some(Failed::Empty);
        }
        if r.whole && self.incomplete {
            return Some(Failed::Cut);
        }
        None
    }
}

impl Content {
    fn inspect(&mut self, kind: &str, v: &Value) {
        let d = &v["delta"];
        match kind {
            "content_block_delta" => match s(&d["type"]) {
                "text_delta" => self.words.push_str(s(&d["text"])),
                "thinking_delta" => self.thoughts.push_str(s(&d["thinking"])),
                "signature_delta" => (),
                _ => {
                    self.visible = true;
                    self.tool = filled(&d["partial_json"]);
                }
            },
            "content_block_start" => self.part(&v["content_block"]),
            "message_delta" => self.stop = true,
            "message_stop" | "response.completed" | "response.incomplete" | "response.done" => {
                self.stop = true;
                self.terminal = true;
            }
            "response.output_item.added" | "response.output_item.done" => self.part(&v["item"]),
            "response.content_part.added"
            | "response.content_part.done"
            | "response.reasoning_summary_part.added"
            | "response.reasoning_summary_part.done" => self.part(&v["part"]),
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                self.thinking = true;
                self.thoughts.push_str(s(d));
            }
            "response.reasoning_summary_text.done" | "response.reasoning_text.done" => {
                self.thinking = true
            }
            "response.output_text.delta" => self.words.push_str(s(d)),
            "response.refusal.delta" => self.text = filled(d),
            "response.function_call_arguments.delta" | "response.custom_tool_call_input.delta" => {
                self.tool = filled(d);
            }
            "" => {
                for choice in rows(&v["choices"]) {
                    let d = &choice["delta"];
                    self.words.push_str(s(&d["content"]));
                    self.text |= filled(&d["content"]) || filled(&d["refusal"]);
                    self.tool |= filled(&d["tool_calls"]) || filled(&d["function_call"]);
                    let reason = s(&d["reasoning_content"]);
                    self.thoughts.push_str(if reason.is_empty() {
                        s(&d["reasoning"])
                    } else {
                        reason
                    });
                    self.visible |= Fault::chat_output(choice);
                    self.stop |= !s(&choice["finish_reason"]).is_empty();
                }
                for candidate in rows(&v["candidates"]) {
                    for part in rows(&candidate["content"]["parts"]) {
                        if part["thought"] == true {
                            self.thoughts.push_str(s(&part["text"]));
                        } else {
                            self.words.push_str(s(&part["text"]));
                        }
                        self.visible |= part.get("text").is_none();
                        self.tool |= filled(&part["functionCall"]);
                    }
                    self.stop |= !s(&candidate["finishReason"]).is_empty();
                }
                self.terminal = self.stop && v["candidates"].is_array();
            }
            _ => (),
        }
        self.text |= !self.words.is_empty();
        self.thought = !self.thoughts.is_empty();
        self.thinking |= self.thought;
        if kind.starts_with("response.") {
            self.visible = Fault::response_output(kind, v);
        } else {
            self.visible |= self.text || self.tool;
        }
    }

    fn part(&mut self, v: &Value) {
        let t = s(&v["type"]);
        self.hidden = t == "redacted_thinking" || !s(&v["encrypted_content"]).is_empty();
        self.thinking = matches!(
            t,
            "thinking" | "redacted_thinking" | "summary_text" | "reasoning_text" | "reasoning"
        );
        self.tool = matches!(
            t,
            "tool_use" | "server_tool_use" | "function_call" | "custom_tool_call"
        );
        self.visible = match t {
            "text" | "output_text" => filled(&v["text"]),
            "message" => rows(&v["content"])
                .iter()
                .any(|p| filled(&p["text"]) || filled(&p["refusal"])),
            _ => t.contains("call") || t.contains("tool") || t.starts_with("mcp_"),
        };
    }
}

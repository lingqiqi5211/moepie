mod gemini;
mod media;
mod messages;
use super::{
    Error, Event, LIMIT, UsageAccumulator, arguments::Arguments, checked, kind::*, thought::Thought,
};
use crate::{
    Protocol, array,
    chat::tidy::Slots,
    ir::Stop,
    request::{reasoning, text},
    string,
};
use serde_json::Value;
use std::collections::HashMap;

impl Stop {
    // The native written-call filter and translated events must agree about
    // which endings can leave an argument unfinished.
    pub(super) fn reason(wire: Protocol, reason: &str, tools: bool) -> Self {
        match reason {
            "length"
            | "max_tokens"
            | "max_output_tokens"
            | "model_context_window_exceeded"
            | "MAX_TOKENS"
            | "incomplete" => Self::Limit,
            "refusal" | "content_filter" | "content-filter" | "SAFETY" => Self::Filter,
            "tool_use" | "tool_calls" | "function_call" if wire == Protocol::Messages => {
                Self::Tools
            }
            ""
            | "STOP"
            | "FINISH_REASON_UNSPECIFIED"
            | "OTHER"
            | "MALFORMED_FUNCTION_CALL"
            | "UNEXPECTED_TOOL_CALL" => {
                if tools {
                    Self::Tools
                } else {
                    Self::End
                }
            }
            _ if wire == Protocol::Gemini => Self::Filter,
            _ if tools => Self::Tools,
            _ => Self::End,
        }
    }
}

pub(crate) struct Decoder {
    pub(super) wire: Protocol,
    pub(super) repairs: super::Repairs,
    id: String,
    started: bool,
    answered: bool,
    pub(crate) gemini: gemini::State,
    pub(super) client: Protocol,
    media: media::State,
    messages: messages::State,
    counters: UsageAccumulator,
    choice: Option<u64>,
    calls: Vec<Arguments>,
    chat_slots: Slots,
    by_index: HashMap<u64, usize>,
    by_id: HashMap<String, usize>,
    thought: Thought,
    seen: std::collections::HashSet<(bool, u64)>,
    seen_ids: std::collections::HashSet<String>,
    retained: usize,
}

fn index(v: &Value) -> Option<u64> {
    if let Some(n) = v.as_u64() {
        return Some(n);
    }
    let n = v.as_f64().or_else(|| v.as_str()?.parse::<f64>().ok())?;
    (n >= 0. && n.fract() == 0. && n < u64::MAX as f64).then_some(n as u64)
}

struct ToolCall<'a> {
    key: &'a str,
    id: &'a str,
    name: &'a str,
}

impl Decoder {
    pub(super) fn restart(&mut self, repairs: super::Repairs) {
        let mut next = Self::new(self.wire, self.client, &self.id);
        next.repairs = repairs;
        next.gemini.keep = self.gemini.keep.take();
        *self = next;
    }

    pub fn new(wire: Protocol, client: Protocol, id: &str) -> Self {
        Self {
            wire,
            repairs: Default::default(),
            client,
            gemini: Default::default(),
            media: Default::default(),
            id: id.into(),
            started: false,
            answered: false,
            messages: messages::State::default(),
            counters: UsageAccumulator::default(),
            choice: None,
            calls: Vec::new(),
            chat_slots: Slots::default(),
            by_index: HashMap::new(),
            by_id: HashMap::new(),
            thought: Thought::default(),
            seen: Default::default(),
            seen_ids: Default::default(),
            retained: 0,
        }
    }

    // Claude can legitimately end a tool loop with no text. A prompt count
    // alone is evidence of an answer. Reasoning alone is not. Chat does not
    // promise usage, and none of the raw relays use this decoder.
    pub(crate) fn check_reply(&mut self, events: Vec<Event>) -> Result<Vec<Event>, Error> {
        if self.wire != Protocol::Chat && !self.answered {
            self.answered = events.iter().any(|event| match event {
                Event::Text(s) => !s.is_empty(),
                Event::Call { .. }
                | Event::Image { .. }
                | Event::Search(_)
                | Event::Stop(Stop::Limit | Stop::Filter) => true,
                Event::Usage(u) if self.wire != Protocol::Gemini => {
                    [u.input, u.output, u.cache_read, u.cache_write]
                        .into_iter()
                        .flatten()
                        .any(|count| count != 0)
                }
                _ => false,
            });
            if !self.answered && matches!(events.last(), Some(Event::Complete)) {
                return Err(Error::Empty);
            }
        }
        Ok(events)
    }

    pub fn eof(&mut self) -> Result<Vec<Event>, Error> {
        if self.wire == Protocol::Gemini {
            return self.gemini_end();
        }
        if self.wire == Protocol::Messages && self.messages.stopped {
            return self.check_reply(vec![Event::Complete]);
        }
        if self.wire != Protocol::Chat || !self.started {
            return Err(Error::Interrupted);
        }
        let mut out = Vec::new();
        self.thought.finish(&mut out);
        for i in 0..self.calls.len() {
            Self::arguments(i, self.repairs.chat_tail(i), &mut out);
        }
        if let Some(reason) = self.repairs.finish()? {
            out.push(Event::Stop(Stop::reason(
                Protocol::Chat,
                reason,
                !self.calls.is_empty(),
            )));
        }
        out.push(Event::Complete);
        Ok(out)
    }

    pub(crate) fn object(&mut self, data: &[u8]) -> Result<Value, Error> {
        self.prepare_object(crate::wire::parse(data, self.wire).map_err(|_| Error::Invalid)?)
    }

    pub(crate) fn prepare_object(&mut self, value: Value) -> Result<Value, Error> {
        let mut v = checked(value)?;
        self.repairs.translated(self.wire, &mut v, &self.id)?;
        Ok(v)
    }

    pub fn frame(&mut self, data: &[u8]) -> Result<Vec<Event>, Error> {
        let mut out = Vec::new();
        if data == b"[DONE]" {
            // Only the native Messages relay accepts this sentinel. A
            // preceding stop_reason still needs clean EOF or message_stop.
            if self.wire == Protocol::Messages {
                return Ok(out);
            }
            if self.wire == Protocol::Chat {
                self.start(&Value::Null, &mut out);
            }
            out.extend(self.eof()?);
            return Ok(out);
        }
        let v = match self.object(data) {
            Ok(v) => v,
            Err(Error::Invalid) => return Ok(out),
            Err(error) => return Err(error),
        };
        match self.wire {
            Protocol::Gemini => self.gemini(&v, &mut out)?,
            Protocol::Chat => self.chat(&v, false, &mut out)?,
            Protocol::Responses => self.responses(&v, &mut out)?,
            Protocol::Messages => self.messages(&v, &mut out)?,
        }
        self.check_reply(out)
    }

    pub fn whole(&mut self, v: &Value) -> Result<Vec<Event>, Error> {
        let mut out = Vec::new();
        match self.wire {
            Protocol::Chat => {
                if array(&v["choices"]).is_empty() {
                    return Err(Error::Invalid);
                }
                self.chat(v, true, &mut out)?;
                self.thought.finish(&mut out);
                out.push(Event::Complete);
            }
            Protocol::Gemini => {
                self.gemini(v, &mut out)?;
                let mut out = self.check_reply(out)?;
                out.extend(self.gemini_end()?);
                return Ok(out);
            }
            Protocol::Messages => self.message_body(v, &mut out)?,
            Protocol::Responses => {
                if !v["output"].is_array() {
                    return Err(Error::Invalid);
                }
                self.start(v, &mut out);
                self.end_response(v, false, &mut out)?;
            }
        }
        self.check_reply(out)
    }

    fn start(&mut self, v: &Value, out: &mut Vec<Event>) {
        if !self.started {
            self.started = true;
            out.push(Event::Start(string(&v["id"]).into()));
        }
    }

    fn chat(&mut self, v: &Value, whole: bool, out: &mut Vec<Event>) -> Result<(), Error> {
        if !v["choices"].is_array() && !v["usage"].is_object() {
            return Ok(());
        }
        self.start(v, out);
        for choice in array(&v["choices"]) {
            if let Some(i) = index(&choice["index"])
                && *self.choice.get_or_insert(i) != i
            {
                continue;
            }
            let d = &choice[if whole { "message" } else { "delta" }];
            let mut thought = reasoning(d);
            for p in array(&d["content"]) {
                if p["type"] == "thinking" {
                    thought.push_str(&text(&p["thinking"]));
                }
            }
            if !thought.is_empty() {
                self.thought.explicit();
                out.push(Event::Thinking(thought));
            }
            let t = text(&d["content"]);
            if !t.is_empty() {
                self.thought.push(&t, out);
            }
            if !array(&d["tool_calls"]).is_empty() || !string(&choice["finish_reason"]).is_empty() {
                self.thought.finish(out);
            }
            if self.client == Protocol::Gemini {
                self.chat_media(d, out)?;
            }
            for (pos, call) in array(&d["tool_calls"]).iter().enumerate() {
                let (slot, first, named) = if whole {
                    (pos, true, true)
                } else {
                    self.chat_slots.locate(call, pos)
                };
                let id = string(&call["id"]);
                let name = string(&call["function"]["name"]);
                let args = string(&call["function"]["arguments"]);
                if !whole {
                    self.reserve(id.len() + 32)?;
                }
                if !named || (first && name.is_empty()) {
                    continue;
                }
                let i = if first {
                    self.open(slot as u64, ToolCall { key: id, id, name }, out)?
                } else if let Some(&i) = self.by_index.get(&(slot as u64)) {
                    i
                } else {
                    continue;
                };
                if !args.is_empty() {
                    let mut delta = self.repairs.chat_part(i, args)?;
                    if whole {
                        delta.push_str(self.repairs.chat_tail(i));
                    }
                    if !delta.is_empty() {
                        out.push(Event::Arguments { index: i, delta });
                    }
                } else if whole && call["function"]["arguments"].is_object() {
                    out.push(Event::Arguments {
                        index: i,
                        delta: call["function"]["arguments"].to_string(),
                    });
                }
            }
            if let Some(reason) = choice["finish_reason"].as_str().filter(|s| !s.is_empty()) {
                out.push(Event::Stop(Stop::reason(
                    Protocol::Chat,
                    reason,
                    !self.calls.is_empty(),
                )));
            }
            if whole {
                break;
            }
        }
        if v["usage"].is_object() {
            out.push(Event::Usage(self.counters.observe(self.wire, &v["usage"])));
        }
        Ok(())
    }

    fn open(
        &mut self,
        slot: u64,
        call: ToolCall<'_>,
        out: &mut Vec<Event>,
    ) -> Result<usize, Error> {
        let ToolCall { key, id, name } = call;
        let index = self.calls.len();
        self.retained += key.len() + id.len() + name.len() + 256;
        if self.retained > LIMIT {
            return Err(Error::Limit);
        }
        let id = if id.is_empty() {
            format!("call_{}_{index}", self.id)
        } else {
            id.into()
        };
        self.by_index.insert(slot, index);
        if !key.is_empty() {
            self.by_id.insert(key.to_owned(), index);
        }
        self.calls.push(Arguments::default());
        out.push(Event::Call {
            index,
            id,
            name: name.into(),
        });
        Ok(index)
    }

    fn reserve(&mut self, n: usize) -> Result<(), Error> {
        self.retained += n;
        if self.retained > LIMIT {
            return Err(Error::Limit);
        }
        Ok(())
    }

    fn arguments(index: usize, delta: &str, out: &mut Vec<Event>) {
        if !delta.is_empty() {
            out.push(Event::Arguments {
                index,
                delta: delta.into(),
            });
        }
    }

    fn lookup(&self, id: &str, slot: Option<u64>) -> Option<usize> {
        self.by_id
            .get(id)
            .copied()
            .or_else(|| self.by_index.get(&slot?).copied())
            .or_else(|| (slot.is_none() && id.is_empty() && self.calls.len() == 1).then_some(0))
    }

    // A provider can send deltas for one output item but only a final
    // snapshot for another. Deduplicate per item, never across the reply.
    fn remember(&mut self, thought: bool, slot: Option<u64>, id: &str) -> Result<bool, Error> {
        let mut fresh = true;
        if let Some(i) = slot.or_else(|| id.is_empty().then_some(0)) {
            if self.seen.insert((thought, i)) {
                self.reserve(32)?;
            } else {
                fresh = false;
            }
        }
        if !id.is_empty() {
            if self.seen_ids.insert(id.into()) {
                self.reserve(id.len() + 48)?;
            } else {
                fresh = false;
            }
        }
        Ok(fresh)
    }

    fn item(
        &mut self,
        item: &Value,
        slot: Option<u64>,
        done: bool,
        out: &mut Vec<Event>,
    ) -> Result<(), Error> {
        if self.client == Protocol::Gemini && done {
            self.response_media(item, slot, out)?;
        }
        match string(&item["type"]) {
            "web_search_call" if !string(&item["action"]["query"]).is_empty() => {
                self.answered = true
            }
            "image_generation_call" if !string(&item["result"]).is_empty() => self.answered = true,
            "function_call" => {
                let id = string(&item["call_id"]);
                let key = item["id"].as_str().filter(|s| !s.is_empty()).unwrap_or(id);
                let name = string(&item["name"]);
                let found = self
                    .by_id
                    .get(key)
                    .copied()
                    .or_else(|| self.by_index.get(&slot?).copied());
                let i = if let Some(i) = found {
                    i
                } else if name.is_empty() {
                    return Ok(());
                } else {
                    self.open(
                        slot.unwrap_or(self.calls.len() as u64),
                        ToolCall { key, id, name },
                        out,
                    )?
                };
                let full;
                let args = if item["arguments"].is_object() {
                    full = item["arguments"].to_string();
                    &full
                } else {
                    string(&item["arguments"])
                };
                if !args.is_empty() {
                    let extra = self.calls[i].snapshot(args);
                    self.reserve(extra)?;
                }
                if done {
                    Self::arguments(i, self.calls[i].flush(), out);
                }
            }
            "message" if done && self.remember(false, slot, string(&item["id"]))? => {
                let s = text(&item["content"]);
                if !s.is_empty() {
                    out.push(Event::Text(s));
                }
            }
            "reasoning" if done && self.remember(true, slot, string(&item["id"]))? => {
                let mut s = text(&item["summary"]);
                if s.is_empty() {
                    s = text(&item["content"]);
                }
                if !s.is_empty() {
                    out.push(Event::Thinking(s));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn responses(&mut self, v: &Value, out: &mut Vec<Event>) -> Result<(), Error> {
        let kind = string(&v["type"]);
        let response = &v["response"];
        let slot = index(&v["output_index"]);
        if !matches!(
            kind,
            CREATED
                | PROGRESS
                | TEXT
                | "response.refusal.delta"
                | THINK
                | "response.reasoning_text.delta"
                | ADDED
                | ITEM_DONE
                | ARGS
                | ARGS_DONE
                | COMPLETED
                | INCOMPLETE
        ) {
            return Ok(());
        }
        let call = self.lookup(string(&v["item_id"]), slot);
        if matches!(kind, ARGS | ARGS_DONE) && call.is_none() {
            return Ok(());
        }
        self.start(response, out);
        if response["usage"].is_object() && !matches!(kind, COMPLETED | INCOMPLETE) {
            out.push(Event::Usage(
                self.counters.observe(self.wire, &response["usage"]),
            ));
        }
        match kind {
            TEXT | "response.refusal.delta" => {
                self.remember(false, slot, string(&v["item_id"]))?;
                out.push(Event::Text(string(&v["delta"]).to_owned()));
            }
            THINK | "response.reasoning_text.delta" => {
                self.remember(true, slot, string(&v["item_id"]))?;
                out.push(Event::Thinking(string(&v["delta"]).to_owned()));
            }
            ADDED | ITEM_DONE => {
                self.item(&v["item"], slot, kind == ITEM_DONE, out)?;
            }
            ARGS | ARGS_DONE => {
                let i = call.expect("known arguments item");
                let data = if kind == ARGS {
                    &v["delta"]
                } else {
                    &v["arguments"]
                };
                let data = string(data);
                if kind == ARGS_DONE {
                    let extra = self.calls[i].snapshot(data);
                    self.reserve(extra)?;
                } else {
                    self.reserve(data.len())?;
                    Self::arguments(i, self.calls[i].delta(data), out);
                }
            }
            COMPLETED | INCOMPLETE => self.end_response(response, kind == INCOMPLETE, out)?,
            _ => {}
        }
        Ok(())
    }

    fn end_response(
        &mut self,
        v: &Value,
        incomplete: bool,
        out: &mut Vec<Event>,
    ) -> Result<(), Error> {
        if !v.is_object()
            || matches!(
                string(&v["status"]),
                "failed" | "cancelled" | "in_progress" | "queued"
            )
        {
            return Err(Error::Invalid);
        }
        for (i, item) in array(&v["output"]).iter().enumerate() {
            self.item(item, Some(i as u64), true, out)?;
        }
        for (i, call) in self.calls.iter_mut().enumerate() {
            Self::arguments(i, call.flush(), out);
        }
        let stop = if incomplete || v["status"] == "incomplete" {
            if v["incomplete_details"]["reason"] == "content_filter" {
                Stop::Filter
            } else {
                Stop::Limit
            }
        } else if !self.calls.is_empty() {
            Stop::Tools
        } else {
            Stop::End
        };
        out.push(Event::Stop(stop));
        out.push(Event::Usage(self.counters.observe(self.wire, &v["usage"])));
        out.push(Event::Complete);
        Ok(())
    }
}

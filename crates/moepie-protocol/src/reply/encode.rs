mod blocks;
mod gemini;
mod media;
use super::{
    Error, Event, LIMIT,
    custom::{self, Custom},
    kind::*,
    usage,
};
use crate::{
    Protocol,
    ir::{Stop, ToolAlias, ToolKind, Usage},
};
use serde_json::{Value, json};
use std::collections::HashMap;

pub(super) struct Encoder {
    client: Protocol,
    gemini: gemini::State,
    stream: bool,
    model: String,
    id: String,
    created: u64,
    seq: u64,
    block: usize,
    arguments: super::arguments::Boundary,
    fresh: bool,
    items: Vec<Item>,
    calls: Vec<usize>,
    usage: Usage,
    stop: Stop,
    retained: usize,
    pub aliases: HashMap<String, ToolAlias>,
    pub complete: bool,
}

enum Kind {
    Extra(Value),
    Text,
    Thinking,
    Call {
        id: String,
        name: String,
        input: Option<Box<Custom>>,
    },
}

struct Item {
    id: String,
    kind: Kind,
    signature: String,
    redacted: Option<String>,
    text: String,
}

impl Item {
    fn part(&self, done: bool) -> Value {
        let text = if done { self.text.as_str() } else { "" };
        match self.kind {
            Kind::Text => json!({"type":"output_text","text":text,"annotations":[]}),
            Kind::Thinking => json!({"type":"summary_text","text":text}),
            Kind::Call { .. } | Kind::Extra(_) => Value::Null,
        }
    }

    fn response(
        &self,
        done: bool,
        phase: Option<&str>,
        aliases: &HashMap<String, ToolAlias>,
    ) -> Value {
        let mut item = json!({"id":self.id,"status":if done {"completed"} else {"in_progress"}});
        let parts = if done { vec![self.part(true)] } else { vec![] };
        match &self.kind {
            Kind::Extra(value) => {
                item.as_object_mut()
                    .unwrap()
                    .extend(value.as_object().unwrap().clone());
                if !done {
                    item.as_object_mut().unwrap().remove("result");
                }
            }
            Kind::Text => {
                item["type"] = "message".into();
                item["role"] = "assistant".into();
                item["content"] = Value::Array(parts);
                if let Some(p) = phase {
                    item["phase"] = p.into();
                }
            }
            Kind::Thinking => {
                item["type"] = "reasoning".into();
                item["summary"] = if self.text.is_empty() {
                    json!([])
                } else {
                    Value::Array(parts)
                };
                if done && let Some(value) = self.sealed() {
                    item["encrypted_content"] = value.into();
                }
            }
            Kind::Call { id, name, input } => {
                let alias = aliases.get(name);
                item["call_id"] = json!(id);
                if alias.is_some_and(|a| a.kind == ToolKind::ClientSearch) {
                    item["type"] = "tool_search_call".into();
                    item["execution"] = "client".into();
                    let args = if done { self.text.trim() } else { "" };
                    item["arguments"] = if args.is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str::<Value>(args)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({"input":args}))
                    };
                    return item;
                }
                item["name"] = json!(alias.map_or(name, |a| &a.name));
                if let Some(a) = alias.filter(|a| !a.namespace.is_empty()) {
                    item["namespace"] = json!(a.namespace);
                    if a.kind == ToolKind::Function {
                        item["encrypted_function_args"] = json!([]);
                    }
                }
                if input.is_some() {
                    item["type"] = "custom_tool_call".into();
                    item["input"] = if done {
                        json!(custom::input(&self.text))
                    } else {
                        "".into()
                    };
                } else {
                    item["type"] = "function_call".into();
                    item["arguments"] = match (done, self.text.trim()) {
                        (false, _) => "".into(),
                        (true, "") => "{}".into(),
                        (true, args) => args.into(),
                    };
                }
            }
        }
        item
    }
}

impl Encoder {
    pub fn new(client: Protocol, model: &str, stream: bool, id: &str, created: u64) -> Self {
        Self {
            client,
            gemini: Default::default(),
            stream,
            model: model.into(),
            id: id.into(),
            created,
            seq: 0,
            block: 0,
            arguments: Default::default(),
            fresh: false,
            items: Vec::new(),
            calls: Vec::new(),
            usage: Usage::default(),
            stop: Stop::End,
            retained: 0,
            aliases: HashMap::new(),
            complete: false,
        }
    }

    pub fn write(&mut self, events: Vec<Event>, out: &mut Vec<u8>) -> Result<(), Error> {
        if self.client == Protocol::Gemini {
            return self.gemini_events(events, out);
        }
        if self.client == Protocol::Messages
            && matches!(events.first(), Some(Event::Start(_)))
            && let Some(Event::Usage(u)) = events.iter().find(|e| matches!(e, Event::Usage(_)))
        {
            self.usage.update(*u);
        }
        for event in events {
            match event {
                Event::Start(id) if self.client == Protocol::Messages => {
                    self.start_message(out, &id)
                }
                Event::Start(id) => {
                    let prefix = if self.client == Protocol::Chat {
                        "chatcmpl-"
                    } else {
                        "resp_"
                    };
                    if !id.is_empty() && id.len() <= 256 {
                        self.id = id;
                    }
                    if !self.id.starts_with(prefix) {
                        self.id.insert_str(0, prefix);
                    }
                    if self.stream {
                        if self.client == Protocol::Chat {
                            self.chat_delta(out, json!({"role":"assistant"}), None);
                        } else {
                            let first = json!({"response":self.response("in_progress",Vec::new())});
                            self.send(out, CREATED, first.clone());
                            self.send(out, PROGRESS, first);
                        }
                    }
                }
                Event::Call { index, id, name } => {
                    if index != self.calls.len() {
                        return Err(Error::Invalid);
                    }
                    let alias = self
                        .aliases
                        .get(&name)
                        .filter(|a| a.kind == ToolKind::Custom);
                    let input = alias.map(|_| Box::<Custom>::default());
                    let name = match (self.client, alias) {
                        (Protocol::Chat, Some(a)) => a.name.clone(),
                        _ => name,
                    };
                    if self.chat_stream() {
                        let mut call = chat_call(&id, &name, input.is_some(), None);
                        call["index"] = index.into();
                        self.chat_delta(out, json!({"tool_calls":[call]}), None);
                    }
                    let i = self.open(out, Kind::Call { id, name, input })?;
                    self.calls.push(i);
                }
                Event::Arguments { index, delta } => {
                    let i = *self.calls.get(index).ok_or(Error::Invalid)?;
                    if !self.chat_stream() {
                        self.append(out, i, &delta)?;
                        continue;
                    }
                    let item = &mut self.items[i];
                    let call = if let Kind::Call {
                        input: Some(input), ..
                    } = &mut item.kind
                    {
                        retain(&mut self.retained, &mut item.text, &delta)?;
                        let piece = input.delta(&item.text);
                        if piece.is_empty() {
                            continue;
                        }
                        json!({"index":index,"custom":{"input":piece}})
                    } else {
                        json!({"index":index,"function":{"arguments":delta}})
                    };
                    self.chat_delta(out, json!({"tool_calls":[call]}), None);
                }
                Event::Image { mime, data } => self.image(out, mime, data)?,
                Event::Search(s) => self.search(out, s)?,
                Event::TextSignature(_) => (),
                Event::ThinkingStart => self.fresh = true,
                Event::Signature(sig)
                    if self.client == Protocol::Responses
                        && sig.issuer == "anthropic"
                        && !sig.data.is_empty() =>
                {
                    let i = self.thinking_item(out)?;
                    retain(&mut self.retained, &mut self.items[i].signature, &sig.data)?;
                }
                Event::Redacted(b)
                    if self.client == Protocol::Responses && b.issuer == "anthropic" =>
                {
                    self.fresh = true;
                    let i = self.thinking_item(out)?;
                    self.retained += b.data.len();
                    if self.retained > LIMIT {
                        return Err(Error::Limit);
                    }
                    self.items[i].redacted = Some(b.data);
                    self.fresh = true;
                }
                Event::Redacted(_) | Event::Signature(_) => (),
                Event::Text(s) => self.text(out, s, false)?,
                Event::Thinking(s) => self.text(out, s, true)?,
                Event::Usage(usage) => self.usage.update(usage),
                Event::Stop(reason) => self.stop = reason,
                Event::Complete => {
                    match self.client {
                        Protocol::Gemini => unreachable!("Gemini has its own collector"),
                        Protocol::Messages => self.finish_message(out)?,
                        Protocol::Chat => self.finish_chat(out),
                        Protocol::Responses => self.finish_responses(out),
                    }
                    self.complete = true;
                }
            }
        }
        Ok(())
    }

    pub fn has_output(&self) -> bool {
        !self.items.is_empty() || !self.gemini.parts.is_empty()
    }

    pub fn failure(&mut self, out: &mut Vec<u8>, detail: &Value) {
        if self.client == Protocol::Gemini {
            super::gemini_failure(out, detail);
        } else if self.client == Protocol::Messages {
            self.fail_message(out, detail);
        } else if self.client == Protocol::Chat {
            super::chat_failure(out, detail, false);
        } else {
            if self.seq == 0 {
                // Even a failure on the first event needs the usual response ID.
                self.write(vec![Event::Start(String::new())], out)
                    .expect("start retains no output");
            }
            // Include the received output in the failed response too. Never
            // give a partial message a final_answer phase or finish a call.
            let output = self
                .items
                .iter()
                .map(|item| {
                    let mut value = item.response(true, None, &self.aliases);
                    value["status"] = "incomplete".into();
                    value
                })
                .collect();
            super::failure::response_failure(
                out,
                detail,
                &self.id,
                self.created,
                &self.model,
                self.seq,
                output,
            );
        }
    }

    pub fn streaming(&self) -> bool {
        self.stream
    }

    fn chat_stream(&self) -> bool {
        self.client == Protocol::Chat && self.stream
    }

    fn text(&mut self, out: &mut Vec<u8>, text: String, thinking: bool) -> Result<(), Error> {
        if text.is_empty() {
            return Ok(());
        }
        if self.chat_stream() {
            let key = if thinking {
                "reasoning_content"
            } else {
                "content"
            };
            self.chat_delta(out, json!({(key):text}), None);
            return Ok(());
        }
        let i = if thinking {
            self.thinking_item(out)?
        } else if matches!(self.items.last().map(|x| &x.kind), Some(Kind::Text)) {
            self.items.len() - 1
        } else {
            self.open(out, Kind::Text)?
        };
        self.append(out, i, &text)
    }

    fn thinking_item(&mut self, out: &mut Vec<u8>) -> Result<usize, Error> {
        if !std::mem::take(&mut self.fresh)
            && matches!(self.items.last().map(|x| &x.kind), Some(Kind::Thinking))
        {
            return Ok(self.items.len() - 1);
        }
        self.open(out, Kind::Thinking)
    }

    fn open(&mut self, out: &mut Vec<u8>, kind: Kind) -> Result<usize, Error> {
        let i = self.items.len();
        self.retained += self.id.len() + 256;
        if self.retained > LIMIT {
            return Err(Error::Limit);
        }
        let prefix = match kind {
            Kind::Extra(ref v) if v["type"] == "web_search_call" => "ws",
            Kind::Extra(_) => "ig",
            Kind::Text => "msg",
            Kind::Thinking => "rs",
            Kind::Call { input: Some(_), .. } => "ctc",
            Kind::Call { ref name, .. }
                if self
                    .aliases
                    .get(name)
                    .is_some_and(|a| a.kind == ToolKind::ClientSearch) =>
            {
                "tsc"
            }
            Kind::Call { .. } => "fc",
        };
        let item = Item {
            id: format!("{prefix}_{}_{i}", self.id),
            kind,
            signature: String::new(),
            redacted: None,
            text: String::new(),
        };
        if self.stream && self.client == Protocol::Responses {
            self.send(
                out,
                ADDED,
                json!({"output_index":i,"item":item.response(false,None,&self.aliases)}),
            );
            if matches!(item.kind, Kind::Text | Kind::Thinking) {
                let (event, key) = if matches!(item.kind, Kind::Text) {
                    (PART_ADDED, "content_index")
                } else {
                    (SUMMARY_ADDED, "summary_index")
                };
                self.send(
                    out,
                    event,
                    json!({"output_index":i,"item_id":item.id,(key):0,"part":item.part(false)}),
                );
            }
        }
        self.items.push(item);
        if self.stream && self.client == Protocol::Messages {
            self.open_block(out);
        }
        Ok(i)
    }

    fn append(&mut self, out: &mut Vec<u8>, i: usize, delta: &str) -> Result<(), Error> {
        let item = &mut self.items[i];
        retain(&mut self.retained, &mut item.text, delta)?;
        if self.stream && self.client == Protocol::Messages {
            if self.block == i {
                item.delta(out, i, delta);
                if matches!(item.kind, Kind::Call { .. }) {
                    self.arguments.push(delta);
                    self.advance_blocks(out, None);
                }
            }
        } else if self.stream {
            let mut fields = json!({"item_id":item.id,"output_index":i,"delta":delta});
            let typ = match &mut item.kind {
                Kind::Text => {
                    fields["content_index"] = 0.into();
                    TEXT
                }
                Kind::Thinking => {
                    fields["summary_index"] = 0.into();
                    THINK
                }
                Kind::Call {
                    input: Some(input), ..
                } => {
                    let piece = input.delta(&item.text);
                    if piece.is_empty() {
                        return Ok(());
                    }
                    fields["delta"] = piece.into();
                    INPUT
                }
                Kind::Extra(_) => return Err(Error::Invalid),
                Kind::Call { .. } => ARGS,
            };
            self.send(out, typ, fields);
        }
        Ok(())
    }

    fn send(&mut self, out: &mut Vec<u8>, kind: &str, mut value: Value) {
        value["type"] = kind.into();
        value["sequence_number"] = self.seq.into();
        self.seq += 1;
        out.extend_from_slice(b"event: ");
        out.extend_from_slice(kind.as_bytes());
        out.push(b'\n');
        data(out, &value);
    }

    fn response(&self, status: &str, output: Vec<Value>) -> Value {
        json!({"id":self.id,"object":"response","model":self.model,"created_at":self.created,"status":status,"output":output,
            "parallel_tool_calls":true,"tool_choice":"auto","tools":[],"error":null})
    }

    fn finish_responses(&mut self, out: &mut Vec<u8>) {
        let reason = match self.stop {
            Stop::Limit => Some("max_output_tokens"),
            Stop::Filter => Some("content_filter"),
            _ => None,
        };
        let last = self
            .items
            .iter()
            .rposition(|x| !matches!(x.kind, Kind::Thinking));
        let mut output = Vec::new();
        for i in 0..self.items.len() {
            let item = &self.items[i];
            let phase = if last.is_some_and(|last| i < last) {
                Some("commentary")
            } else if reason.is_none() {
                Some("final_answer")
            } else {
                None
            };
            let value = item.response(true, phase, &self.aliases);
            if self.stream {
                let id = &item.id;
                if matches!(item.kind, Kind::Call { input: Some(_), .. }) {
                    self.send(
                        out,
                        INPUT_DONE,
                        json!({"item_id":id,"output_index":i,"input":value["input"]}),
                    );
                } else if value["type"] == "function_call" {
                    let mut args = json!({"item_id":id,"output_index":i,"call_id":value["call_id"],"name":value["name"],"arguments":value["arguments"]});
                    if let Some(ns) = value.get("namespace") {
                        args["namespace"] = ns.clone();
                        args["encrypted_function_args"] = json!([]);
                    }
                    self.send(out, ARGS_DONE, args);
                } else if !matches!(item.kind, Kind::Call { .. }) && !item.text.is_empty() {
                    let (done, part, key) = if matches!(item.kind, Kind::Text) {
                        (TEXT_DONE, PART_DONE, "content_index")
                    } else {
                        (THINK_DONE, SUMMARY_DONE, "summary_index")
                    };
                    let text = json!({"item_id":id,"output_index":i,(key):0,"text":item.text});
                    let fields =
                        json!({"item_id":id,"output_index":i,(key):0,"part":item.part(true)});
                    self.send(out, done, text);
                    self.send(out, part, fields);
                }
                self.send(out, ITEM_DONE, json!({"output_index":i,"item":value}));
            }
            output.push(value);
        }
        let (status, kind) = if reason.is_some() {
            ("incomplete", INCOMPLETE)
        } else {
            ("completed", COMPLETED)
        };
        let mut response = self.response(status, output);
        response["incomplete_details"] = reason.map(|r| json!({"reason":r})).unwrap_or_default();
        response["usage"] = usage::write(self.usage, self.client);
        if self.stream {
            self.send(out, kind, json!({"response":response}));
        } else {
            serde_json::to_writer(out, &response).expect("JSON value");
        }
    }

    fn chat_chunk(&self, out: &mut Vec<u8>, choices: Value, usage: Value) {
        data(
            out,
            &json!({"id":self.id,"object":"chat.completion.chunk","created":self.created,"model":self.model,"choices":choices,"usage":usage}),
        );
    }

    fn chat_delta(&self, out: &mut Vec<u8>, delta: Value, finish: Option<&str>) {
        self.chat_chunk(
            out,
            json!([{"index":0,"delta":delta,"finish_reason":finish}]),
            Value::Null,
        );
    }

    fn finish_chat(&self, out: &mut Vec<u8>) {
        let finish = match self.stop {
            Stop::Tools => "tool_calls",
            Stop::Limit => "length",
            Stop::Filter => "content_filter",
            Stop::End => "stop",
        };
        let usage = usage::write(self.usage, self.client);
        if self.stream {
            self.chat_delta(out, json!({}), Some(finish));
            self.chat_chunk(out, json!([]), usage);
            out.extend_from_slice(b"data: [DONE]\n\n");
            return;
        }
        let (mut text, mut thought, mut calls) = (String::new(), String::new(), Vec::new());
        let mut extras = serde_json::Map::new();
        for item in &self.items {
            match &item.kind {
                Kind::Extra(v) => {
                    for (k, a) in v.as_object().unwrap() {
                        extras
                            .entry(k.clone())
                            .or_insert_with(|| json!([]))
                            .as_array_mut()
                            .unwrap()
                            .extend_from_slice(crate::array(a));
                    }
                }
                Kind::Text => text.push_str(&item.text),
                Kind::Thinking => thought.push_str(&item.text),
                Kind::Call { id, name, input } => {
                    calls.push(chat_call(id, name, input.is_some(), Some(&item.text)));
                }
            }
        }
        let mut msg = json!({"role":"assistant","content":(!text.is_empty()).then_some(text)});
        msg.as_object_mut().unwrap().extend(extras);
        if !thought.is_empty() {
            msg["reasoning_content"] = thought.into();
        }
        if !calls.is_empty() {
            msg["tool_calls"] = Value::Array(calls);
        }
        let whole = json!({"id":self.id,"object":"chat.completion","created":self.created,"model":self.model,
            "choices":[{"index":0,"message":msg,"finish_reason":finish}],"usage":usage});
        serde_json::to_writer(out, &whole).expect("JSON value");
    }
}

fn retain(total: &mut usize, text: &mut String, delta: &str) -> Result<(), Error> {
    *total += delta.len();
    if *total > LIMIT {
        return Err(Error::Limit);
    }
    text.push_str(delta);
    Ok(())
}

// A streamed call starts with an empty fragment. Only a finished function
// needs a default JSON argument when the provider left it blank.
fn chat_call(id: &str, name: &str, custom: bool, arguments: Option<&str>) -> Value {
    if custom {
        let input = arguments.map(custom::input).unwrap_or_default();
        return json!({"type":"custom","id":id,"custom":{"name":name,"input":input}});
    }
    let args = match arguments {
        None => "",
        Some(s) if s.trim().is_empty() => "{}",
        Some(s) => s,
    };
    json!({"type":"function","id":id,"function":{"name":name,"arguments":args}})
}

fn data(out: &mut Vec<u8>, value: &Value) {
    out.extend_from_slice(b"data: ");
    serde_json::to_writer(&mut *out, value).expect("JSON value");
    out.extend_from_slice(b"\n\n");
}

//! Wire-level request edits and native Chat replies. Preserve opaque fields
//! and number spelling when a history or tool repair is unnecessary.

mod json_model;
pub(crate) mod tidy;

use crate::{
    Protocol,
    reply::{self, Error},
    request::history,
};

use std::ops::Range;

use json_model::JsonModel;

use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(borrow)]
    model: &'a RawValue,
    #[serde(borrow)]
    messages: Option<&'a RawValue>,
    #[serde(borrow)]
    tools: Option<&'a RawValue>,
    #[serde(borrow)]
    input: Option<&'a RawValue>,
    #[serde(borrow)]
    reasoning_effort: Option<&'a RawValue>,
    #[serde(borrow)]
    reasoning: Option<&'a RawValue>,
    #[serde(borrow)]
    output_config: Option<&'a RawValue>,
    #[serde(borrow)]
    thread: Option<&'a RawValue>,
    stream: Option<bool>,
}

#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    role: Option<&'a RawValue>,
}

pub struct Request<'a> {
    pub model: String,
    trimmed: bool,
    original: &'a [u8],
    envelope: Envelope<'a>,
}

impl<'a> Request<'a> {
    pub fn parse(body: &'a [u8]) -> Option<Self> {
        if body.trim_ascii_start().first() != Some(&b'{') {
            return None;
        }
        let envelope: Envelope<'_> = serde_json::from_slice(body).ok()?;
        let name: String = serde_json::from_str(envelope.model.get()).ok()?;
        let model = name.trim();
        if model.is_empty() {
            return None;
        }
        Some(Self {
            model: model.to_owned(),
            trimmed: model.len() != name.len(),
            original: body,
            envelope,
        })
    }

    pub fn streaming(&self) -> bool {
        self.envelope.stream.unwrap_or(false)
    }

    pub fn names_thread(&self) -> bool {
        self.envelope.thread.is_some()
    }

    /// Direct Chat edits without history or tool repairs.
    pub fn upstream(&self, model: &str) -> Vec<u8> {
        self.rewrite(model, Protocol::Chat, true, Vec::new())
    }

    /// Count the same repaired history as generation, without generation options.
    pub fn count_body(&self, model: &str) -> Vec<u8> {
        let mut edits = self.paired();
        if model != self.model || self.trimmed {
            edits.push((
                span(self.original, self.envelope.model),
                serde_json::to_vec(model).expect("model string"),
            ));
        }
        crate::wire::apply(self.original, edits)
    }

    fn paired(&self) -> Vec<(Range<usize>, Vec<u8>)> {
        let mut edits = Vec::new();
        if let Some(messages) = self.envelope.messages
            && let Some(paired) = crate::messages::pair(messages.get())
        {
            edits.push((span(self.original, messages), paired));
        }
        edits
    }

    pub fn native(&self, model: &str, protocol: Protocol) -> Vec<u8> {
        let mut changes = Vec::new();
        let mut roles = false;
        match protocol {
            Protocol::Gemini => return crate::gemini::native(self.original).unwrap_or_default(),
            Protocol::Chat => {
                if let Some(messages) = self.envelope.messages
                    && messages.get().contains("\"tools\"")
                    && let Some(out) = self.lifted(model, messages)
                {
                    return out;
                }
                if let Some(tools) = self.envelope.tools
                    && let Some(v) = history::tools(tools.get())
                {
                    changes.push((span(self.original, tools), v));
                }
                if let Some(messages) = self.envelope.messages
                    && let Some(v) = history::chat(messages.get())
                {
                    changes.push((span(self.original, messages), v));
                } else if changes.is_empty() {
                    return self.upstream(model);
                } else {
                    roles = true;
                }
            }
            Protocol::Messages => {
                changes = self.paired();
                if !crate::anthropic_model(model) && !top_level(self.original, "thinking").seen {
                    let at = self.original.trim_ascii_end().len() - 1;
                    changes.push((at..at, br#","thinking":{"type":"disabled"}"#.to_vec()));
                }
            }
            Protocol::Responses => {
                if let Some(input) = self.envelope.input
                    && let Some(v) = history::responses(input.get())
                {
                    changes.push((span(self.original, input), v));
                }
            }
        }
        self.rewrite(model, protocol, roles, changes)
    }

    // Only materialize the two affected fields for mid-conversation tools.
    fn lifted(&self, model: &str, messages: &RawValue) -> Option<Vec<u8>> {
        use serde_json::Value;
        let fields: std::collections::HashMap<String, &RawValue> =
            serde_json::from_slice(self.original).ok()?;
        let mut projection = Value::Object(Default::default());
        projection["messages"] = serde_json::from_str(messages.get()).ok()?;
        if let Some(raw) = fields.get("tools") {
            projection["tools"] = serde_json::from_str(raw.get()).ok()?;
        }
        if !crate::request::tools::lift(&mut projection, Protocol::Chat)? {
            return None;
        }
        let mut turns =
            history::normalize_chat(std::mem::take(projection["messages"].as_array_mut()?)).items;
        for item in &mut turns {
            if item["role"] == "developer" {
                item["role"] = "system".into();
            }
        }
        let mut changes = vec![(
            span(self.original, messages),
            serde_json::to_vec(&turns).ok()?,
        )];
        let raw = projection["tools"].to_string();
        let defs = history::tools(&raw).unwrap_or_else(|| raw.into_bytes());
        if let Some(field) = fields.get("tools") {
            changes.push((span(self.original, field), defs));
        } else if defs != b"[]" {
            let at = self.original.trim_ascii_end().len() - 1;
            changes.push((at..at, [b",\"tools\":".as_slice(), &defs].concat()));
        }
        Some(self.rewrite(model, Protocol::Chat, false, changes))
    }

    fn rewrite(
        &self,
        model: &str,
        protocol: Protocol,
        roles: bool,
        mut changes: Vec<(Range<usize>, Vec<u8>)>,
    ) -> Vec<u8> {
        let body = self.original;
        // fitEffort in 0.1.17 resolves the ultra alias before consulting
        // model levels. Do not reserialize the surrounding reasoning object.
        let effort = match protocol {
            Protocol::Gemini => None,
            Protocol::Messages => self
                .envelope
                .output_config
                .and_then(|raw| top_level(raw.get().as_bytes(), "effort").value),
            Protocol::Chat => self.envelope.reasoning_effort,
            Protocol::Responses => self
                .envelope
                .reasoning
                .and_then(|raw| top_level(raw.get().as_bytes(), "effort").value),
        };
        if let Some(raw) = effort
            && raw.get().starts_with('"')
            && serde_json::from_str::<String>(raw.get())
                .is_ok_and(|s| s.trim().eq_ignore_ascii_case("ultra"))
        {
            changes.push((span(body, raw), br#""max""#.to_vec()));
        }
        if model != self.model || self.trimmed {
            let name = serde_json::to_vec(model).expect("a JSON string");
            changes.push((span(body, self.envelope.model), name));
        }
        if roles
            && let Some(messages) = self.envelope.messages
            && messages.get().contains("\"developer\"")
            && let Ok(messages) = serde_json::from_str::<Vec<Message<'_>>>(messages.get())
        {
            for role in messages.iter().filter_map(|m| m.role) {
                if role.get() == r#""developer""# {
                    changes.push((span(body, role), br#""system""#.to_vec()));
                }
            }
        }
        crate::wire::apply(body, changes)
    }
}

// A borrowed RawValue is a slice of the input, including the quotes.
pub(crate) fn span(body: &[u8], value: &RawValue) -> Range<usize> {
    let start = value.get().as_ptr().addr() - body.as_ptr().addr();
    start..start + value.get().len()
}

// Bound the time an individual SSE line can hold up delivery. JSON replies
// use a separate incremental scanner and never wait for an entire line.
const PREFIX: usize = 64 * 1024;

/// Restore the name the caller used in a JSON reply or each SSE data line.
/// A partial line may end inside a UTF-8 sequence, escape or CRLF pair.
pub struct Reply {
    model: Vec<u8>,
    json: Option<JsonModel>,
    pending: Vec<u8>,
    passthrough: bool,
    tidy: tidy::Tidy,
    repairs: reply::Repairs,
    done_line: bool,
    terminal: bool,
}

impl Reply {
    pub fn new(model: &str, sse: bool) -> Self {
        Self {
            model: serde_json::to_vec(model).expect("a JSON string"),
            json: (!sse).then(JsonModel::default),
            pending: Vec::new(),
            passthrough: false,
            tidy: tidy::Tidy::default(),
            repairs: Default::default(),
            done_line: false,
            terminal: false,
        }
    }

    pub fn with_repairs(mut self, repairs: reply::Repairs) -> Self {
        self.repairs = repairs;
        self
    }
    pub fn keep_vendor(&mut self) {
        self.model.clear();
    }
    pub fn into_json(mut self) -> Self {
        self.json = Some(JsonModel::default());
        self
    }
    pub fn inspect(prefix: &[u8]) -> bool {
        [b"\"tool_calls\"".as_slice(), b"\"reasoning"]
            .iter()
            .any(|key| memchr::memmem::find(prefix, key).is_some())
    }
    pub fn complete(&self) -> bool {
        self.terminal
    }

    pub fn interrupted(&mut self, out: &mut Vec<u8>) -> Error {
        // A reset can still deliver the last complete JSON value, but only
        // a clean end of stream permits synthesizing a missing stop.
        let start = out.len();
        if self.pending_json()
            && let Err(e) = self.flush(out).and_then(|()| check_line(out, start))
        {
            return e;
        }
        Error::Read
    }

    fn pending_json(&self) -> bool {
        self.pending
            .strip_prefix(b"data:")
            .is_some_and(|data| serde_json::from_slice::<serde::de::IgnoredAny>(data).is_ok())
    }

    /// Relay SSE incrementally. Keep the raw line path for ordinary events,
    /// but send an upstream error through the same filter as a JSON error.
    pub fn read(&mut self, chunk: Option<&[u8]>, out: &mut Vec<u8>) -> Result<(), Error> {
        let Some(chunk) = chunk else {
            if self.repairs.observes()
                && let Some(data) = self.pending.strip_prefix(b"data:")
                && data.trim_ascii() != b"[DONE]"
                && !self.pending_json()
            {
                self.pending.clear();
            }
            let start = out.len();
            self.flush(out)?;
            check_line(out, start)?;
            return self.end(out);
        };
        for line in chunk.split_inclusive(|&b| b == b'\n') {
            let start = out.len();
            // A diagnostic longer than the inspection window cannot be
            // redacted safely. Never release its first half as raw data.
            if !self.passthrough
                && self.pending.len() < PREFIX
                && self.pending.len() + line.len() >= PREFIX
            {
                let prefix = [&self.pending[..], &line[..PREFIX - self.pending.len()]].concat();
                if let Some(data) = prefix.strip_prefix(b"data:") {
                    Self::check_prefix(data)?;
                }
            }
            self.part(line, line.ends_with(b"\n"), out)?;
            check_line(out, start)?;
            if self.complete() {
                break;
            }
        }
        Ok(())
    }

    // Check the key even if this prefix ends inside its value. An error
    // mentioned inside a quoted message or tool payload is ordinary output.
    pub fn check_prefix(bytes: &[u8]) -> Result<(), Error> {
        if Self::may_be_error(bytes) {
            // The rest of the object may be outside the window. Apply the
            // normal rules to complete fields and fail closed on a cut error.
            let mut fields = serde_json::Value::Null;
            for key in ["error", "type", "status"] {
                let field = top_level(bytes, key);
                if let Some(raw) = field.value {
                    fields[key] = serde_json::from_str(raw.get()).map_err(|_| Error::Limit)?;
                } else if field.seen && key == "error" {
                    return Err(Error::Limit);
                }
            }
            reply::check_failure(&fields).map_err(|_| Error::Limit)?;
        }
        Ok(())
    }

    fn may_be_error(bytes: &[u8]) -> bool {
        memchr::memmem::find(bytes, b"\"error\"").is_some()
            || memchr::memmem::find(bytes, b"failed\"").is_some()
            || memchr::memmem::find(bytes, b"cancelled\"").is_some()
            || memchr::memmem::find(bytes, b"\\u").is_some()
    }

    pub fn checked_whole(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        if Self::may_be_error(bytes)
            && let Ok(value) = serde_json::from_slice(bytes)
        {
            reply::check_failure(&value)?;
        }
        Ok(self.whole(bytes))
    }

    pub fn whole(&mut self, bytes: &[u8]) -> Vec<u8> {
        let repaired = self
            .tidy
            .repair(bytes, false, &mut self.repairs)
            .ok()
            .flatten();
        self.push(repaired.as_deref().unwrap_or(bytes))
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        if let Some(json) = &mut self.json {
            return if self.model.is_empty() {
                chunk.to_vec()
            } else {
                json.push(chunk, &self.model)
            };
        }
        let mut out = Vec::new();
        for line in chunk.split_inclusive(|&b| b == b'\n') {
            let _ = self.part(line, line.ends_with(b"\n"), &mut out);
        }
        out
    }

    fn part(&mut self, chunk: &[u8], end: bool, out: &mut Vec<u8>) -> Result<(), Error> {
        if self.passthrough {
            out.extend_from_slice(chunk);
        } else {
            let mut take = chunk.len().min(PREFIX.saturating_sub(self.pending.len()));
            self.pending.extend_from_slice(&chunk[..take]);
            let inspect = self.pending.len() > PREFIX
                || self.pending.len() == PREFIX
                    && (self.repairs.observes() || Self::inspect(&self.pending));
            if inspect {
                if self.pending.len() + chunk.len() - take > reply::LIMIT {
                    return Err(Error::Limit);
                }
                self.pending.extend_from_slice(&chunk[take..]);
                take = chunk.len();
            }
            if end || self.pending.len() == PREFIX && !inspect {
                self.flush(out)?;
                out.extend_from_slice(&chunk[take..]);
                self.passthrough = true;
            }
        }
        if end {
            self.passthrough = false;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = self.flush(&mut out);
        out
    }

    fn end(&mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        if let Some(reason) = self.repairs.finish()? {
            out.extend_from_slice(b"\n\ndata: ");
            let finish = serde_json::json!({"choices":[{"delta":{},"index":0,"finish_reason":reason}],"object":"chat.completion.chunk"});
            serde_json::to_writer(&mut *out, &finish).unwrap();
            out.extend_from_slice(b"\n\n");
            if !self.done_line {
                out.extend_from_slice(b"data: [DONE]\n\n");
            }
        }
        Ok(())
    }
    fn flush(&mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        if self
            .pending
            .strip_prefix(b"data:")
            .is_some_and(|v| v.trim_ascii() == b"[DONE]")
        {
            self.done_line = true;
            self.end(out)?;
        }
        let mut line = &self.pending[..];
        let repaired;
        if self.done_line && matches!(line, b"\n" | b"\r\n") {
            self.terminal = true;
        }
        if let Some(data) = line.strip_prefix(b"data:") {
            self.done_line = data.trim_ascii() == b"[DONE]";
            if let Some(v) = self.tidy.repair(data, true, &mut self.repairs)? {
                let tail = &line[line.trim_ascii_end().len()..];
                repaired = [b"data: ".as_slice(), &v, tail].concat();
                line = &repaired;
            }
        }
        if !self.model.is_empty()
            && let Some(json) = line.strip_prefix(b"data:")
            && json.trim_ascii_start().first() == Some(&b'{')
            && let Some(value) = top_level(json, "model")
                .value
                .filter(|v| v.get().starts_with('"'))
        {
            let at = span(line, value);
            out.extend_from_slice(&line[..at.start]);
            out.extend_from_slice(&self.model);
            out.extend_from_slice(&line[at.end..]);
        } else {
            out.extend_from_slice(line);
        }
        self.pending.clear();
        Ok(())
    }
}

fn check_line(out: &mut Vec<u8>, start: usize) -> Result<(), Error> {
    if let Some(data) = out[start..].strip_prefix(b"data:")
        && Reply::may_be_error(data)
        && let Ok(value) = serde_json::from_slice(data)
        && let Err(err) = reply::check_failure(&value)
    {
        out.truncate(start);
        return Err(err);
    }
    Ok(())
}

#[derive(Default)]
struct Field<'a> {
    seen: bool,
    value: Option<&'a RawValue>,
}

// A nested model or error in a tool call is not a response field.
fn top_level<'a>(prefix: &'a [u8], wanted: &'static str) -> Field<'a> {
    use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};

    struct Find<'a, 'de>(&'a mut Field<'de>, &'static str);
    impl<'de> Visitor<'de> for Find<'_, 'de> {
        type Value = ();

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("Chat response object")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
            while let Some(key) = map.next_key::<String>()? {
                if key == self.1 {
                    self.0.seen = true;
                    self.0.value = Some(map.next_value()?);
                    break;
                }
                map.next_value::<IgnoredAny>()?;
            }
            Ok(())
        }
    }
    let mut found = Field::default();
    // serde expects the closing brace even on early return. Only the field
    // read successfully before that point is of interest here.
    let _ = serde_json::Deserializer::from_slice(prefix).deserialize_map(Find(&mut found, wanted));
    found
}

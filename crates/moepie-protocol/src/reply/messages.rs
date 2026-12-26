//! Native Messages replies never go through the generation collector. Edit
//! only the model and a missing string signature on a thinking block.
use super::{Error, LIMIT, kind::*, native::write};
use crate::{
    messages::{Fields, field, replace},
    sse,
};
use serde_json::{Value, json, value::RawValue};

fn unsigned(block: &RawValue) -> Option<String> {
    let raw = block.get();
    let b: Fields = serde_json::from_str(raw).ok()?;
    if field(&b, "type") != "thinking" {
        return None;
    }
    let mut result = match b.get("signature") {
        Some(s) if s.get().starts_with('"') => return None,
        Some(s) => replace(raw, s, "\"\""),
        None => format!("{},\"signature\":\"\"}}", &raw[..raw.len() - 1]),
    };
    if !b.contains_key("thinking") {
        result.insert_str(result.len() - 1, ",\"thinking\":\"\"");
    }
    Some(result)
}

fn patch(raw: &str, model: &str, whole: bool) -> Option<String> {
    let fields: Fields = serde_json::from_str(raw).ok()?;
    let mut changed = None;
    if whole
        && raw.contains("thinking")
        && let Some(content) = fields.get("content")
        && let Ok(blocks) = serde_json::from_str::<Vec<&RawValue>>(content.get())
    {
        let mut fixes = Vec::new();
        for b in blocks {
            if let Some(next) = unsigned(b) {
                fixes.push((crate::chat::span(raw.as_bytes(), b), next));
            }
        }
        if !fixes.is_empty() {
            let mut result = raw.to_owned();
            for (at, next) in fixes.into_iter().rev() {
                result.replace_range(at, &next);
            }
            changed = Some(result);
        }
    }
    let after = changed.as_deref().unwrap_or(raw);
    let fields: Fields = serde_json::from_str(after).ok()?;
    if !model.is_empty()
        && let Some(m) = fields
            .get("model")
            .filter(|s| s.get().starts_with('"') && s.get() != model)
    {
        return Some(replace(after, m, model));
    }
    changed
}

pub struct Messages {
    model: String,
    frames: sse::Frames,
    repairs: super::Repairs,
    complete: bool,
}

impl Messages {
    pub fn new(model: &str) -> Self {
        Self {
            model: json!(model).to_string(),
            frames: Default::default(),
            repairs: Default::default(),
            complete: false,
        }
    }
    pub fn keep_vendor(&mut self) {
        self.model.clear();
    }
    pub fn with_repairs(mut self, repairs: super::Repairs) -> Self {
        self.repairs = repairs;
        self
    }
    pub fn complete(&self) -> bool {
        self.complete
    }

    pub fn whole(&self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        if bytes.len() > LIMIT {
            return Err(Error::Limit);
        }
        let fields: Fields = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        check(&fields)?;
        let fixed = self.repairs.inputs(bytes, &fields);
        let bytes = fixed.as_deref().unwrap_or(bytes);
        let raw = std::str::from_utf8(bytes).map_err(|_| Error::Invalid)?;
        Ok(patch(raw, &self.model, true).map_or_else(|| bytes.to_vec(), String::into_bytes))
    }

    pub fn interrupted(&mut self, out: &mut Vec<u8>) -> Error {
        if self.frames.recoverable()
            && let Err(e) = self.read(Some(b"\n\n"), out)
        {
            return e;
        }
        Error::Read
    }

    pub fn read(&mut self, chunk: Option<&[u8]>, out: &mut Vec<u8>) -> Result<(), Error> {
        if self.complete {
            return Ok(());
        }
        self.frames.read(chunk, |record| {
            let data = sse::data(record);
            sse::check_error(record, &data)?;
            if data.trim_ascii() == b"[DONE]" {
                write(out, record, None);
                self.complete = true;
                return Ok(true);
            }
            let fixed = arguments(&mut self.repairs, &data)?;
            let data = fixed.as_deref().unwrap_or(&data);
            let Ok(fields) = serde_json::from_slice::<Fields>(data) else {
                write(out, record, None);
                return Ok(false);
            };
            check(&fields)?;
            let raw = std::str::from_utf8(data).map_err(|_| Error::Invalid)?;
            let changed = match field(&fields, "type").as_str() {
                MESSAGE_START => fields.get("message").and_then(|msg| {
                    patch(msg.get(), &self.model, false).map(|new| replace(raw, msg, &new))
                }),
                BLOCK_START => fields
                    .get("content_block")
                    .and_then(|b| unsigned(b).map(|new| replace(raw, b, &new))),
                MESSAGE_STOP => {
                    self.complete = true;
                    None
                }
                _ => None,
            };
            write(
                out,
                record,
                changed.as_deref().map(str::as_bytes).or(fixed.as_deref()),
            );
            Ok(self.complete)
        })?;
        if chunk.is_none() && !self.complete {
            return Err(Error::Interrupted);
        }
        Ok(())
    }
}

fn arguments(repairs: &mut super::Repairs, data: &[u8]) -> Result<Option<Vec<u8>>, Error> {
    if ![
        b"tool_use".as_slice(),
        b"input_json_delta",
        b"content_block_stop",
    ]
    .iter()
    .any(|k| memchr::memmem::find(data, k).is_some())
    {
        return Ok(None);
    }
    if let Ok(fields) = serde_json::from_slice::<Fields>(data)
        && field(&fields, "type") == BLOCK_START
    {
        return Ok(repairs.inputs(data, &fields));
    }
    let Ok(mut v) = serde_json::from_slice(data) else {
        return Ok(None);
    };
    if repairs.messages(&mut v)? {
        return Ok(Some(v.to_string().into_bytes()));
    }
    Ok(None)
}

fn check(fields: &Fields<'_>) -> Result<(), Error> {
    if fields.contains_key("error") || field(fields, "type") == "error" {
        let detail = fields
            .get("error")
            .map(|s| serde_json::from_str::<Value>(s.get()))
            .transpose()
            .map_err(|_| Error::Invalid)?;
        super::check_failure(
            &json!({"type":field(fields,"type"),"error":detail,"message":field(fields,"message")}),
        )?;
    }
    Ok(())
}

pub(super) fn send(out: &mut Vec<u8>, kind: &str, mut value: Value) {
    value["type"] = kind.into();
    out.extend_from_slice(b"event: ");
    out.extend_from_slice(kind.as_bytes());
    out.extend_from_slice(b"\ndata: ");
    serde_json::to_writer(&mut *out, &value).expect("event");
    out.extend_from_slice(b"\n\n");
}

pub fn failure(out: &mut Vec<u8>, detail: &Value) {
    let mut error = json!({"message":detail["message"],"type":"api_error"});
    if let Some(code) = detail.get("code") {
        error["code"] = code.clone();
    }
    send(out, "error", json!({"error":error}));
}

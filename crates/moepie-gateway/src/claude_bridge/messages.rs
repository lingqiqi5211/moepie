//! The local child speaks Messages. Keep its native thought blocks in the
//! reply shared by the client encoder and the parked tool history.
use super::{
    StartError,
    records::{USAGE, usage_count},
};
use moepie_protocol::{
    reply::{Error, LIMIT, kind::*},
    sse::{self, Frames},
};
use serde_json::{Value, json};
use std::{io, io::Write};

pub(super) struct Encoded {
    pub message: Value,
    pub bytes: Vec<u8>,
}

pub(super) fn encode(message: &Value, model: &str) -> io::Result<Encoded> {
    let id = message["id"].as_str().ok_or_else(invalid)?;
    let id = if id.starts_with("msg_") {
        id.to_owned()
    } else {
        format!("msg_{id}")
    };
    let source = message["content"].as_array().ok_or_else(invalid)?;
    let mut content: Vec<Value> = Vec::new();
    for block in source {
        match block["type"].as_str() {
            Some("text") => {
                let text = block["text"].as_str().ok_or_else(invalid)?;
                if !text.is_empty() {
                    merge_text(&mut content, text);
                }
            }
            Some("tool_use") if block["input"].is_object() => content.push(block.clone()),
            Some("thinking") => {
                let text = block["thinking"].as_str().unwrap_or_default();
                let signature = block["signature"].as_str().unwrap_or_default();
                content.push(json!({"type":"thinking", "thinking":text, "signature":signature}));
            }
            Some("redacted_thinking") if block["data"].is_string() => content.push(block.clone()),
            _ => {}
        }
    }
    if content.is_empty() {
        return Err(invalid());
    }
    let mut usage = json!({});
    for key in USAGE {
        usage[key] = usage_count(&message["usage"], key)
            .unwrap_or_default()
            .into();
    }
    if let Some(creation) = message["usage"]["cache_creation"].as_object() {
        usage["cache_creation"] = Value::Object(creation.clone());
    }
    let stop = reason(&message["stop_reason"], &content);
    let mut head = json!({"id":id, "type":"message", "role":"assistant", "model":model,
        "content":[], "stop_reason":null, "stop_sequence":null, "usage":usage});
    head["usage"]["output_tokens"] = 0.into();
    let mut bytes = Vec::new();
    write_frame(&mut bytes, &json!({"type":MESSAGE_START,"message":head}))?;
    for (index, block) in content.iter().enumerate() {
        write_block(&mut bytes, index, block)?;
    }
    let stop_sequence = &message["stop_sequence"];
    write_frame(
        &mut bytes,
        &json!({"type":MESSAGE_DELTA,"delta":{"stop_reason":stop,"stop_sequence":stop_sequence},"usage":usage}),
    )?;
    write_frame(&mut bytes, &json!({"type":MESSAGE_STOP}))?;
    head["content"] = Value::Array(content);
    head["usage"] = usage;
    head["stop_reason"] = stop.into();
    head["stop_sequence"] = stop_sequence.clone();
    Ok(Encoded {
        message: head,
        bytes,
    })
}

fn merge_text(content: &mut Vec<Value>, text: &str) {
    if let Some(last) = content.last_mut()
        && last["type"] == "text"
        && let Value::String(previous) = &mut last["text"]
    {
        previous.push_str(text);
    } else {
        content.push(json!({"type":"text", "text":text}));
    }
}

fn reason<'a>(reason: &'a Value, content: &[Value]) -> &'a str {
    match reason.as_str() {
        Some(
            stop @ ("max_tokens"
            | "model_context_window_exceeded"
            | "stop_sequence"
            | "pause_turn"
            | "refusal"
            | "tool_use"),
        ) => stop,
        _ if content.iter().any(|block| block["type"] == "tool_use") => "tool_use",
        _ => "end_turn",
    }
}

fn write_block(bytes: &mut Vec<u8>, index: usize, block: &Value) -> io::Result<()> {
    let mut start = block.clone();
    let mut deltas = Vec::new();
    match block["type"].as_str() {
        Some("text") => {
            start["text"] = "".into();
            deltas.push(json!({"type":"text_delta","text":block["text"]}));
        }
        Some("thinking") => {
            start["thinking"] = "".into();
            start["signature"] = "".into();
            deltas.push(json!({"type":"thinking_delta","thinking":block["thinking"]}));
            if block["signature"] != "" {
                deltas.push(json!({"type":"signature_delta","signature":block["signature"]}));
            }
        }
        Some("tool_use") => {
            start["input"] = json!({});
            deltas
                .push(json!({"type":"input_json_delta","partial_json":block["input"].to_string()}));
        }
        _ => {}
    }
    write_frame(
        bytes,
        &json!({"type":BLOCK_START,"index":index,"content_block":start}),
    )?;
    for delta in deltas {
        write_frame(
            bytes,
            &json!({"type":BLOCK_DELTA,"index":index,"delta":delta}),
        )?;
    }
    write_frame(bytes, &json!({"type":BLOCK_STOP,"index":index}))
}

pub(super) fn frame(value: &Value) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    write_frame(&mut bytes, value)?;
    Ok(bytes)
}

fn write_frame(bytes: &mut Vec<u8>, value: &Value) -> io::Result<()> {
    let kind = value["type"].as_str().ok_or_else(invalid)?;
    write!(bytes, "event: {kind}\ndata: ")?;
    serde_json::to_writer(&mut *bytes, value)?;
    bytes.extend_from_slice(b"\n\n");
    if bytes.len() > LIMIT {
        return Err(invalid());
    }
    Ok(())
}

pub(super) async fn collect(
    mut source: reqwest::Response,
    model: &str,
) -> Result<Vec<u8>, StartError> {
    let mut frames = Frames::default();
    let mut collected = Collected::default();
    let mut received = 0;
    while let Some(chunk) = source.chunk().await.map_err(|_| StartError::Transport)? {
        received += chunk.len();
        if received > LIMIT {
            return Err(StartError::Transport);
        }
        frames
            .read(Some(&chunk), |record| {
                let data = sse::event(record, sse::Format::Lines).data;
                if !data.is_empty() {
                    collected.event(serde_json::from_slice(&data).map_err(|_| Error::Invalid)?)?;
                }
                Ok(false)
            })
            .map_err(|_| StartError::Transport)?;
    }
    let mut message = collected
        .message
        .filter(|_| collected.complete)
        .ok_or(StartError::Transport)?;
    message["model"] = model.into();
    serde_json::to_vec(&message).map_err(|_| StartError::Transport)
}

#[derive(Default)]
struct Collected {
    message: Option<Value>,
    active: Option<(u64, Value)>,
    complete: bool,
}

impl Collected {
    fn event(&mut self, mut row: Value) -> Result<(), Error> {
        if row["type"] == MESSAGE_START && self.message.is_none() && row["message"].is_object() {
            let mut message = row["message"].take();
            message["type"] = "message".into();
            message["role"] = "assistant".into();
            message["content"] = json!([]);
            self.message = Some(message);
            return Ok(());
        }
        let message = self
            .message
            .as_mut()
            .filter(|_| !self.complete)
            .ok_or(Error::Invalid)?;
        let index = row["index"].as_u64();
        match row["type"].as_str() {
            Some(BLOCK_START) if self.active.is_none() && row["content_block"].is_object() => {
                self.active = Some((index.ok_or(Error::Invalid)?, row["content_block"].take()));
            }
            Some(BLOCK_DELTA) => {
                let (_, block) = self
                    .active
                    .as_mut()
                    .filter(|(at, _)| Some(*at) == index)
                    .ok_or(Error::Invalid)?;
                add_delta(block, &row["delta"])?;
            }
            Some(BLOCK_STOP) => {
                let (_, mut block) = self
                    .active
                    .take()
                    .filter(|(at, _)| Some(*at) == index)
                    .ok_or(Error::Invalid)?;
                if block["type"] == "tool_use"
                    && let Some(json) = block["input"].as_str()
                {
                    let input: Value = serde_json::from_str(json).map_err(|_| Error::Invalid)?;
                    if !input.is_object() {
                        return Err(Error::Invalid);
                    }
                    block["input"] = input;
                }
                message["content"]
                    .as_array_mut()
                    .ok_or(Error::Invalid)?
                    .push(block);
            }
            Some(MESSAGE_DELTA) if self.active.is_none() => {
                for name in ["stop_reason", "stop_sequence"] {
                    if row["delta"].get(name).is_some() {
                        message[name] = row["delta"][name].take();
                    }
                }
                if let Some(usage) = row["usage"].as_object_mut() {
                    if !message["usage"].is_object() {
                        message["usage"] = json!({});
                    }
                    message["usage"]
                        .as_object_mut()
                        .ok_or(Error::Invalid)?
                        .append(usage);
                }
            }
            Some(MESSAGE_STOP) if self.active.is_none() && message["stop_reason"].is_string() => {
                self.complete = true
            }
            _ => return Err(Error::Invalid),
        }
        Ok(())
    }
}

fn add_delta(block: &mut Value, delta: &Value) -> Result<(), Error> {
    let (field, key) = match (block["type"].as_str(), delta["type"].as_str()) {
        (Some("text"), Some("text_delta")) => ("text", "text"),
        (Some("thinking"), Some("thinking_delta")) => ("thinking", "thinking"),
        (Some("thinking"), Some("signature_delta")) => ("signature", "signature"),
        (Some("tool_use"), Some("input_json_delta")) => ("input", "partial_json"),
        _ => return Ok(()),
    };
    let piece = delta[key].as_str().ok_or(Error::Invalid)?;
    if let Value::String(text) = &mut block[field] {
        text.push_str(piece);
    } else {
        block[field] = piece.into();
    }
    Ok(())
}

pub(super) fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "incomplete or unexpected Claude Code reply",
    )
}

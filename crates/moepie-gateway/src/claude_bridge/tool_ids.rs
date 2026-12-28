//! Preserve explicit call/result IDs before the codecs repair their pairing.
use moepie_protocol::Protocol;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{borrow::Cow, collections::HashSet};

#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(borrow)]
    messages: Option<&'a RawValue>,
    #[serde(borrow)]
    input: Option<&'a RawValue>,
    #[serde(borrow)]
    contents: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Row<'a> {
    #[serde(borrow)]
    role: Option<&'a RawValue>,
    #[serde(borrow, rename = "type")]
    kind: Option<&'a RawValue>,
    #[serde(borrow)]
    content: Option<&'a RawValue>,
    #[serde(borrow)]
    tool_calls: Option<&'a RawValue>,
    #[serde(borrow)]
    parts: Option<&'a RawValue>,
    #[serde(borrow)]
    tool_call_id: Option<&'a RawValue>,
    #[serde(borrow)]
    call_id: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Part<'a> {
    #[serde(borrow, rename = "type")]
    kind: Option<&'a RawValue>,
    #[serde(borrow)]
    id: Option<&'a RawValue>,
    #[serde(borrow)]
    tool_use_id: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present", rename = "functionCall")]
    function_call: Option<&'a RawValue>,
    #[serde(
        borrow,
        default,
        deserialize_with = "present",
        rename = "functionResponse"
    )]
    function_response: Option<&'a RawValue>,
}

/// An empty vector means there is no current tool result. An empty ID marks
/// ambiguous evidence so the Claude bridge rejects it before opening a run.
pub(crate) fn tool_result_ids(source: Protocol, body: &[u8]) -> Vec<String> {
    let Ok(text) = str::from_utf8(body) else {
        return Vec::new();
    };
    // These protocol discriminators use ASCII letters and underscores. A
    // Unicode escape can hide any of them, so scan the borrowed rows then.
    let possible = match source {
        Protocol::Messages => text.contains("tool_result"),
        Protocol::Chat => text.contains("\"tool\""),
        Protocol::Responses => text.contains("_call_output"),
        Protocol::Gemini => text.contains("functionResponse"),
    };
    if !possible && !text.contains(r"\u") {
        return Vec::new();
    }
    let Ok(envelope) = serde_json::from_str::<Envelope<'_>>(text) else {
        return vec![String::new()];
    };
    let (wire, marker) = match source {
        Protocol::Messages | Protocol::Chat => (envelope.messages, "assistant"),
        Protocol::Responses => (envelope.input, "assistant"),
        Protocol::Gemini => (envelope.contents, "model"),
    };
    let mut calls = Vec::new();
    let mut results = Vec::new();
    let mut earlier = 0;
    for raw in array(wire) {
        let Ok(row) = serde_json::from_str::<Row<'_>>(raw.get()) else {
            return vec![String::new()];
        };
        let kind = string(row.kind);
        let role = string(row.role);
        let function = matches!(kind.as_ref(), "function_call" | "custom_tool_call");
        if role == marker || source == Protocol::Responses && function {
            earlier = results.len();
        }
        if explicit_tools(source, row, (&role, &kind), (&mut calls, &mut results)).is_err() {
            return vec![String::new()];
        }
    }
    if results.len() == earlier {
        return Vec::new();
    }
    let call_ids = calls.iter().collect::<HashSet<_>>();
    let result_ids = results.iter().collect::<HashSet<_>>();
    if call_ids.len() != calls.len()
        || result_ids.len() != results.len()
        || call_ids != result_ids
        || results.iter().any(String::is_empty)
    {
        return vec![String::new()];
    }
    results
}

fn explicit_tools(
    source: Protocol,
    row: Row<'_>,
    (role, kind): (&str, &str),
    (calls, results): (&mut Vec<String>, &mut Vec<String>),
) -> serde_json::Result<()> {
    match source {
        Protocol::Messages => {
            for block in parts(row.content)? {
                match string(block.kind).as_ref() {
                    "tool_use" => calls.push(string(block.id).into_owned()),
                    "tool_result" => results.push(string(block.tool_use_id).into_owned()),
                    _ => (),
                }
            }
        }
        Protocol::Chat => {
            calls.extend(
                parts(row.tool_calls)?
                    .into_iter()
                    .map(|call| string(call.id).into_owned()),
            );
            if role == "tool" {
                results.push(string(row.tool_call_id).into_owned());
            }
        }
        Protocol::Responses => match kind {
            "function_call" | "custom_tool_call" => calls.push(string(row.call_id).into_owned()),
            "function_call_output" | "custom_tool_call_output" => {
                results.push(string(row.call_id).into_owned());
            }
            _ => (),
        },
        Protocol::Gemini => {
            for block in parts(row.parts)? {
                for (raw, ids) in [
                    (block.function_call, &mut *calls),
                    (block.function_response, &mut *results),
                ] {
                    if let Some(raw) = raw {
                        let part = serde_json::from_str::<Part<'_>>(raw.get())?;
                        ids.push(string(part.id).into_owned());
                    }
                }
            }
        }
    }
    Ok(())
}

fn present<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<&'de RawValue>, D::Error> {
    Deserialize::deserialize(input).map(Some)
}

fn array(value: Option<&RawValue>) -> Vec<&RawValue> {
    value
        .and_then(|raw| serde_json::from_str(raw.get()).ok())
        .unwrap_or_default()
}

fn parts(value: Option<&RawValue>) -> serde_json::Result<Vec<Part<'_>>> {
    match value.map(RawValue::get).filter(|raw| raw.starts_with('[')) {
        Some(array) => serde_json::from_str(array),
        None => Ok(Vec::new()),
    }
}

fn string(value: Option<&RawValue>) -> Cow<'_, str> {
    let Some(raw) = value.map(RawValue::get) else {
        return Cow::Borrowed("");
    };
    if let Ok(text) = serde_json::from_str::<&str>(raw) {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(serde_json::from_str(raw).unwrap_or_default())
    }
}

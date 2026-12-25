//! Project the fields used by outage policy and accounting. In particular,
//! large reasoning strings, images and tool arguments stay on the wire.
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};

#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(borrow)]
    choices: Option<Vec<Choice<'a>>>,
    #[serde(borrow)]
    candidates: Option<Vec<Candidate<'a>>>,
    #[serde(borrow)]
    content: Option<Vec<Part<'a>>>,
    #[serde(borrow)]
    output: Option<Vec<Part<'a>>>,
    #[serde(default)]
    usage: Value,
    #[serde(default, rename = "usageMetadata")]
    gemini: Value,
    #[serde(default, rename = "promptFeedback")]
    feedback: Value,
    #[serde(default)]
    error: Value,
    #[serde(default)]
    status: Value,
    #[serde(default)]
    stop_reason: Value,
    #[serde(default)]
    stop_details: Value,
    #[serde(default)]
    incomplete_details: Value,
    #[serde(default, rename = "type")]
    kind: Value,
}
#[derive(Deserialize)]
struct Choice<'a> {
    #[serde(borrow)]
    message: Option<Message<'a>>,
    finish_reason: Option<String>,
}
#[derive(Deserialize, Default)]
struct Message<'a> {
    #[serde(borrow)]
    content: Option<&'a RawValue>,
    #[serde(borrow)]
    tool_calls: Option<&'a RawValue>,
    #[serde(borrow)]
    reasoning: Option<&'a RawValue>,
    #[serde(borrow)]
    reasoning_content: Option<&'a RawValue>,
}
#[derive(Deserialize)]
struct Candidate<'a> {
    #[serde(rename = "finishReason")]
    finish: Option<String>,
    #[serde(borrow)]
    content: Option<Content<'a>>,
}
#[derive(Deserialize)]
struct Content<'a> {
    #[serde(borrow)]
    parts: Option<Vec<Part<'a>>>,
}
#[derive(Deserialize)]
struct Part<'a> {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(borrow)]
    text: Option<&'a RawValue>,
    #[serde(borrow)]
    thinking: Option<&'a RawValue>,
    #[serde(borrow)]
    refusal: Option<&'a RawValue>,
    #[serde(borrow)]
    content: Option<Vec<Part<'a>>>,
    #[serde(borrow)]
    summary: Option<Vec<Part<'a>>>,
}

// Preserve missing, empty and present values. Never decode generated strings.
fn marker(v: Option<&RawValue>) -> Option<&'static str> {
    v.map(|v| match v.get() {
        "\"\"" | "false" => "",
        s if s.starts_with(['[', '{']) && s[1..s.len() - 1].trim_ascii().is_empty() => "",
        _ => "+",
    })
}
fn parts_of(values: Option<Vec<Part<'_>>>) -> Option<Vec<Value>> {
    values.map(|parts| {
        parts.into_iter().map(|p| json!({
        "type":p.kind,"text":marker(p.text),"thinking":marker(p.thinking),
        "refusal":marker(p.refusal),"content":parts_of(p.content),"summary":parts_of(p.summary)
    })).collect()
    })
}

pub(super) fn read(raw: &[u8]) -> serde_json::Result<Value> {
    let v: Envelope = serde_json::from_slice(raw)?;
    let choices: Vec<_> = v
        .choices
        .into_iter()
        .flatten()
        .map(|c| {
            let m = c.message.unwrap_or_default();
            json!({"finish_reason":c.finish_reason,"message":{
                "content":marker(m.content),"tool_calls":marker(m.tool_calls),
                "reasoning":marker(m.reasoning),"reasoning_content":marker(m.reasoning_content)
            }})
        })
        .collect();
    let candidates: Vec<_> = v.candidates.into_iter().flatten().map(|c| {
        json!({"finishReason":c.finish,"content":{"parts":parts_of(c.content.and_then(|v|v.parts))}})
    }).collect();
    Ok(
        json!({"choices":choices,"candidates":candidates,"content":parts_of(v.content),
        "output":parts_of(v.output),"error":v.error,"status":v.status,"type":v.kind,
        "stop_reason":v.stop_reason,"stop_details":v.stop_details,"incomplete_details":v.incomplete_details,
        "usage":v.usage,"usageMetadata":v.gemini,"promptFeedback":v.feedback}),
    )
}

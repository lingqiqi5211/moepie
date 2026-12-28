//! Ordered evidence for conversations that are still owned by this host.
use super::{Invocation, Mode};
use crate::session::SessionKey;
use moepie_core::accounts::AccountKey;
use moepie_protocol::{
    Protocol,
    ir::{Choice, Content, Opaque, Part, Request, Role, Turn},
    request,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) struct Scope {
    session: SessionKey,
    generation: u64,
    account: AccountKey,
    user: String,
    model: String,
    mode: Mode,
}

impl Scope {
    pub(super) fn of(call: &Invocation) -> Self {
        Self {
            session: call.session,
            generation: call.generation,
            account: call.account.clone(),
            user: call.user.clone(),
            model: call.model.clone(),
            mode: call.mode,
        }
    }
}

#[derive(Clone, Copy, Default, Eq, Hash, PartialEq)]
pub(super) struct History([u8; 32]);

impl History {
    pub(super) fn of(turns: &[Turn]) -> Self {
        turns
            .iter()
            .fold(Self::default(), |prefix, turn| prefix.then(turn))
    }

    pub(super) fn assistant(self, message: &Value) -> Option<Self> {
        let body = json!({"messages":[{"role":"assistant", "content":message["content"]}]});
        let request = request::parse(Protocol::Messages, body.to_string().as_bytes()).ok()?;
        let turn = request.turns.first()?;
        (turn.role == Role::Assistant).then(|| self.then(turn))
    }

    pub(super) fn then(self, turn: &Turn) -> Self {
        let mut hash = Sha256::new();
        hash.update(self.0);
        hash.update([match turn.role {
            Role::User => 0,
            Role::Assistant => 1,
        }]);
        hash.update(parts(&turn.parts).to_string());
        Self(hash.finalize().into())
    }
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) struct Settings([u8; 32]);

impl Settings {
    pub(super) fn of(request: &Request) -> Self {
        let choice = match &request.choice {
            None => Value::Null,
            Some(Choice::Auto) => json!(["auto"]),
            Some(Choice::None) => json!(["none"]),
            Some(Choice::Required) => json!(["required"]),
            Some(Choice::Named(name)) => json!(["named", name]),
        };
        let tools = request.tools.iter().map(|t| {
            json!([
                t.name,
                t.description,
                t.schema,
                t.strict,
                t.cache.as_ref().map(|mark| &mark.ttl)
            ])
        });
        let options = json!({
            "instructions": parts(&request.instructions), "tools": tools.collect::<Vec<_>>(),
            "choice": choice, "parallel": request.parallel, "max_tokens": request.max_tokens,
            "stop": request.stop_sequences, "thinking": request.thinking, "hour_marks": request.hour_marks,
            "temperature": request.temperature, "top_p": request.top_p, "effort": request.effort,
            "off_level": request.off_level, "tier": request.tier, "cache_key": request.cache_key,
            "format": request.format, "web_search": request.web_search,
            "google_tools": request.google_tools, "generation": request.generation,
        });
        Self(Sha256::digest(options.to_string()).into())
    }
}

/// Preserve the explicit results before a codec pairs the history, removes
/// duplicates or supplies a placeholder for an unanswered call.
pub(crate) fn tool_result_ids(source: Protocol, body: &[u8]) -> Vec<String> {
    let Ok(body) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let (rows, marker) = match source {
        Protocol::Messages => (&body["messages"], "assistant"),
        Protocol::Chat => (&body["messages"], "assistant"),
        Protocol::Responses => (&body["input"], ""),
        Protocol::Gemini => (&body["contents"], "model"),
    };
    let Some(rows) = rows.as_array() else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for row in rows.iter().rev() {
        if row["role"] == marker
            || source == Protocol::Responses
                && matches!(
                    row["type"].as_str(),
                    Some("function_call" | "custom_tool_call")
                )
        {
            break;
        }
        match source {
            Protocol::Messages if row["role"] == "user" => ids.extend(
                row["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .rev()
                    .filter(|part| part["type"] == "tool_result")
                    .map(|part| explicit_id(&part["tool_use_id"])),
            ),
            Protocol::Chat if row["role"] == "tool" => ids.push(explicit_id(&row["tool_call_id"])),
            Protocol::Responses
                if matches!(
                    row["type"].as_str(),
                    Some("function_call_output" | "custom_tool_call_output")
                ) =>
            {
                ids.push(explicit_id(&row["call_id"]));
            }
            Protocol::Gemini => ids.extend(
                row["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .rev()
                    .filter_map(|part| part.get("functionResponse"))
                    .map(|part| explicit_id(&part["id"])),
            ),
            _ => (),
        }
    }
    ids.reverse();
    ids
}

fn explicit_id(id: &Value) -> String {
    id.as_str().unwrap_or_default().to_owned()
}

fn parts(parts: &[Part]) -> Value {
    Value::Array(
        parts
            .iter()
            .map(|part| {
                json!([
                    content(&part.content),
                    part.cache.as_ref().map(|mark| &mark.ttl),
                    part.signature.as_ref().map(opaque),
                    part.interrupted,
                    part.result_name,
                    part.media_type,
                ])
            })
            .collect(),
    )
}

fn opaque(value: &Opaque) -> Value {
    json!([value.issuer, value.data])
}

fn content(part: &Content) -> Value {
    match part {
        Content::Text(text) => json!(["text", text]),
        Content::Image { url, detail } => json!(["image", url, detail]),
        Content::File {
            media_type,
            data,
            file_id,
        } => json!(["file", media_type, data, file_id]),
        Content::Thinking(text) => json!(["thinking", text]),
        Content::Redacted(value) => json!(["redacted", opaque(value)]),
        Content::Call {
            id,
            name,
            arguments,
        } => json!(["call", id, name, arguments]),
        Content::Result {
            call_id,
            parts: result,
            failed,
        } => {
            json!(["result", call_id, parts(result), failed])
        }
    }
}

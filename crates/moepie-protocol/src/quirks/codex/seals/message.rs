use super::{AgentError, agent_parts, notice, possible_agent, sealed_part};
use serde::Deserialize;
use serde_json::value::RawValue;

// Typed fields reject duplicate keys, including escaped spellings. A map
// would hide earlier values while leaving their bytes in the copied spans.
#[derive(Deserialize)]
struct Input<'a> {
    #[serde(borrow)]
    input: Option<&'a RawValue>,
}
#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    content: Option<&'a RawValue>,
}

/// Before vendor selection, replace only sealed MESSAGE fragments. Copy every
/// other byte from the request, including the original reasoning history.
pub fn without_sealed_messages(body: Vec<u8>) -> Result<Vec<u8>, AgentError> {
    let root: Input = serde_json::from_slice(&body).map_err(|_| AgentError::SealedTask)?;
    let Some(items) = root
        .input
        .and_then(|v| serde_json::from_str::<Vec<&RawValue>>(v.get()).ok())
    else {
        return Ok(body);
    };
    let mut out = Vec::new();
    let mut at = 0;
    for raw in items {
        let Some(item) = possible_agent(raw) else {
            continue;
        };
        let message: Message =
            serde_json::from_str(raw.get()).map_err(|_| AgentError::SealedTask)?;
        let Some(parts) = agent_parts(&item) else {
            continue;
        };
        let replacement = notice(&item, &parts)?;
        let content = message.content.ok_or(AgentError::SealedTask)?;
        let original: Vec<&RawValue> =
            serde_json::from_str(content.get()).map_err(|_| AgentError::SealedTask)?;
        for part in original.into_iter().filter(|p| sealed_part(p)) {
            let span = crate::chat::span(&body, part);
            out.extend_from_slice(&body[at..span.start]);
            out.extend_from_slice(replacement.get().as_bytes());
            at = span.end;
        }
    }
    if at == 0 {
        return Ok(body);
    }
    out.extend_from_slice(&body[at..]);
    Ok(out)
}

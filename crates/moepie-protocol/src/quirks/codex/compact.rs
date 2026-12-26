//! Codex compaction request shapes. The gateway owns retries and failure counts.
use super::{
    Action, AgentError, List, Object, edit, edit_items, get, items::message, kind, null, put, text,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::value::RawValue;

// openai/codex prompts/templates/compact (Apache-2.0), as used in 0.1.17.
const PROMPT:&str="You are performing a CONTEXT CHECKPOINT COMPACTION. Create a handoff summary for another LLM that will resume the task.

Include:
- Current progress and key decisions made
- Important context, constraints, or user preferences
- What remains to be done (clear next steps)
- Any critical data, examples, or references needed to continue

Be concise, structured, and focused on helping the next LLM seamlessly continue the work.";
const PREFIX: &str = "Another language model started to solve this problem and produced a summary of its thinking process. You also have access to the state of the tools that were used by that language model. Use this to build on the work that has already been done and avoid duplicating work. Here is the summary produced by the other language model, use the information in this summary to assist with your own analysis:";
const TURN: &str = "x-codex-turn-metadata";
const MARK: &str = "magpie1:";

pub fn local_checkpoint(text: &str) -> String {
    format!("{MARK}{}", STANDARD.encode(text))
}

pub fn is_local_checkpoint(value: &str) -> bool {
    value.starts_with(MARK)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    /// A turn returning to Codex's own model, including its /compact endpoint.
    Own,
    /// A routed model that can process compaction_trigger itself.
    Native,
    /// Ask the routed model for a summary as a normal Responses request.
    Summary,
}

#[must_use]
pub struct PreparedInput {
    pub body: Vec<u8>,
    pub compact: bool,
    /// Positions of invalid local base64 summaries omitted from the outgoing
    /// history. Report these to the caller before sending the prepared turn.
    pub invalid_summaries: Vec<usize>,
}

pub fn prepare_input(body: Vec<u8>, mode: InputMode, model: Option<&str>) -> PreparedInput {
    let mut compact = false;
    let mut invalid_summaries = vec![];
    let body = edit(body, |root| {
        if let Some(name) = model {
            put(root, "model", name);
        }
        let changed = super::edit_indexed(root, |at, item| match kind(item).as_str() {
            "compaction" | "compaction_summary" => {
                let enc = text(item, "encrypted_content");
                let Some(local) = enc.strip_prefix(MARK) else {
                    return Action::Keep;
                };
                let Ok(bytes) = STANDARD.decode(local.replace(['\r', '\n'], "")) else {
                    invalid_summaries.push(at);
                    return Action::Drop;
                };
                let summary = format!("{PREFIX}\n{}", String::from_utf8_lossy(&bytes));
                *item = user(&summary);
                Action::Update
            }
            "compaction_trigger" if mode == InputMode::Summary => {
                compact = true;
                *item = user(PROMPT);
                Action::Update
            }
            "reasoning" if mode == InputMode::Own => {
                let enc = text(item, "encrypted_content");
                if enc.is_empty()
                    || enc.starts_with(crate::messages::MARK)
                    || !null(item, "content")
                        && !get::<List>(item, "content").is_some_and(|a| a.is_empty())
                {
                    Action::Drop
                } else {
                    Action::Keep
                }
            }
            _ => Action::Keep,
        });
        if compact {
            summary_settings(root);
        }
        changed || model.is_some()
    });
    PreparedInput {
        body,
        compact,
        invalid_summaries,
    }
}

fn user(s: &str) -> Object {
    serde_json::from_str(message("user", s).get()).unwrap()
}

fn summary_settings(root: &mut Object) {
    edit_items(root, |item| {
        if kind(item) == "additional_tools" {
            Action::Drop
        } else {
            Action::Keep
        }
    });
    put(root, "tools", List::new());
    put(root, "tool_choice", "auto");
    put(root, "parallel_tool_calls", false);
    if let Some(mut m) = get::<Object>(root, "client_metadata")
        && let Some(updated) = local_turn(&text(&m, TURN))
    {
        put(&mut m, TURN, updated);
        put(root, "client_metadata", m);
    }
}

/// Use the same edit for the HTTP header and its embedded copy. Only replace
/// the exact, unambiguous CLI token so the rest of the metadata stays intact.
pub fn local_turn(meta: &str) -> Option<String> {
    let m: Object = serde_json::from_str(meta).ok()?;
    let c = get::<Object>(&m, "compaction")?;
    let implementation = get::<String>(&c, "implementation")?;
    if implementation == "responses" {
        return None;
    }
    let old = format!(
        "\"implementation\":{}",
        serde_json::to_string(&implementation).ok()?
    );
    (meta.matches(&old).count() == 1)
        .then(|| meta.replacen(&old, r#""implementation":"responses""#, 1))
}

/// The gateway additionally excludes the native backend path.
pub fn previous_model(header: &str, body: &[u8]) -> bool {
    let embedded;
    let turn = if header.is_empty() {
        let Ok(root) = serde_json::from_slice::<Object>(body) else {
            return false;
        };
        let Some(client) = get::<Object>(&root, "client_metadata") else {
            return false;
        };
        embedded = text(&client, TURN);
        &embedded
    } else {
        header
    };
    serde_json::from_str::<Object>(turn)
        .ok()
        .and_then(|m| get::<Object>(&m, "compaction"))
        .is_some_and(|m| {
            matches!(
                text(&m, "reason").as_str(),
                "model_downshift" | "comp_hash_changed"
            )
        })
}

pub fn compact_key(body: &[u8]) -> Option<String> {
    let root = serde_json::from_slice::<crate::messages::Fields>(body).ok()?;
    let key = crate::messages::field(&root, "prompt_cache_key");
    if key.is_empty() {
        return None;
    }
    let model = match root.get("model").map(|v| v.get()) {
        None | Some("null") => String::new(),
        Some(v) => serde_json::from_str(v).ok()?,
    };
    Some(format!("{model}\0{key}"))
}

fn parts(item: &Object, key: &str) -> String {
    if let Some(s) = get::<String>(item, key) {
        return s;
    }
    get::<List>(item, key)
        .unwrap_or_default()
        .iter()
        .filter_map(|v| serde_json::from_str::<Object>(v.get()).ok())
        .map(|p| text(&p, "text"))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
fn fallback(item: &Object, key: &str, default: &str) -> String {
    get::<String>(item, key)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.into())
}
fn item_text(raw: &RawValue) -> Option<(String, String)> {
    let item = serde_json::from_str::<Object>(raw.get()).ok()?;
    if let Some(transcript) = super::seals::sealed_transcript(&item) {
        return Some(("user".into(), transcript));
    }
    let pair = match kind(&item).as_str() {
        "message" | "" => (fallback(&item, "role", "user"), parts(&item, "content")),
        "agent_message" => ("user".into(), parts(&item, "content")),
        "function_call" | "custom_tool_call" => (
            "tool call".into(),
            format!(
                "{} {}",
                text(&item, "name"),
                fallback(&item, "arguments", &text(&item, "input"))
            ),
        ),
        "function_call_output" | "custom_tool_call_output" => {
            let mut s = parts(&item, "output");
            if s.len() > 4000 {
                s = format!(
                    "{}\n…\n{}",
                    &s[..s.floor_char_boundary(2000)],
                    &s[s.ceil_char_boundary(s.len() - 2000)..]
                );
            }
            ("tool output".into(), s)
        }
        "reasoning" => ("reasoning".into(), parts(&item, "summary")),
        _ => return None,
    };
    Some(pair)
}

/// Keep the visible transcript and mark any sealed content omitted from it.
pub fn plain_compact(body: Vec<u8>) -> Result<Vec<u8>, AgentError> {
    const MAX: usize = 400_000;
    Ok(edit(body, |root| {
        let mut parts = vec![];
        let mut size = 0;
        let items = get::<List>(root, "input").unwrap_or_default();
        for (role, s) in items.iter().rev().filter_map(|v| item_text(v)) {
            if s.trim().is_empty() || s == PROMPT {
                continue;
            }
            let part = format!("[{role}]\n{s}\n\n");
            size += part.len();
            parts.push(part);
            if size > MAX {
                break;
            }
        }
        parts.reverse();
        let mut transcript = parts.concat();
        if size > MAX {
            transcript = format!(
                "…\n{}",
                &transcript[transcript.ceil_char_boundary(size - MAX)..]
            );
        }
        let prefix = format!("This is the conversation so far:\n\n{transcript}");
        put(
            root,
            "input",
            [message("user", &prefix), message("user", PROMPT)],
        );
        root.remove("previous_response_id");
        true
    }))
}

/// `why` is a client-safe explanation, without provider credentials or raw errors.
pub fn local_summary(body: &[u8], why: &str) -> Result<String, AgentError> {
    let mut asked = vec![];
    let mut last = String::new();
    let items = serde_json::from_slice::<Object>(body)
        .ok()
        .and_then(|m| get::<List>(&m, "input"))
        .unwrap_or_default();
    for (role, s) in items.iter().filter_map(|v| item_text(v)) {
        let s = s.trim();
        if s.is_empty() || s == PROMPT {
            continue;
        }
        match role.as_str() {
            "user" => asked.push(s.to_owned()),
            "assistant" => last = s.to_owned(),
            _ => (),
        }
    }
    let mut start = asked.len();
    let mut budget = 80_000;
    while start > 0 && asked[start - 1].len() <= budget {
        start -= 1;
        budget -= asked[start].len();
    }
    let mut out = format!(
        "This conversation was compacted without a model ({why}). It contains what the user asked"
    );
    if start > 0 {
        out.push_str(&format!(
            " (the latest {} of {} messages)",
            asked.len() - start,
            asked.len()
        ));
    }
    out.push_str(" and the last reply. Look at the workspace for where the work stands before going on.\n\n## The user's messages\n");
    for s in &asked[start..] {
        out.push_str(&format!("\n{s}\n"));
    }
    if !last.is_empty() {
        out.push_str(&format!("\n## The last reply\n\n{last}\n"));
    }
    Ok(out)
}

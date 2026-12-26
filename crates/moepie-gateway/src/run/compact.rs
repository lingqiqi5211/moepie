//! Compaction prompts from the clients supported by 0.1.17.
use axum::http::HeaderMap;
use moepie_protocol::ir::{Content, Request, Role};

const SYSTEM: &[&str] = &[
    "You are a helpful AI assistant tasked with summarizing conversations.",
    "You are a context summarization agent.",
    "You are a context summarization assistant.",
    "You are a specialized system component responsible for distilling chat history into a structured XML <state_snapshot>",
    "You are the component that summarizes a conversation when its context window is about to overflow.",
    "You are a context compaction engine. Your summary will REPLACE the original messages in the conversation context window.",
    "You are a helpful assistant that compacts conversation context.",
    "You are compacting a long conversation so it can continue WITHOUT losing context.",
    "You are UPDATING an existing conversation summary with new activity so the conversation can continue WITHOUT losing context.",
];
const ASK: &[&str] = &[
    "Your task is to create a detailed summary of the conversation so far",
    "You are performing a CONTEXT CHECKPOINT COMPACTION.",
    "You are now given a task to compact this conversation context",
    "Merge the previous summary with the new conversation.",
    "Here is the full conversation to compact.",
];
fn leads(text: &str, prompts: &[&str]) -> bool {
    prompts
        .iter()
        .any(|p| text.find(p).is_some_and(|i| i <= 2048))
}
pub(super) fn matches(headers: &HeaderMap, ir: &Request) -> bool {
    if let Some(mark) = headers
        .get("x-deepseek-harness-compact")
        .and_then(|v| v.to_str().ok())
        && !matches!(
            mark.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "no" | "off"
        )
    {
        return true;
    }
    let mut offset = 0;
    for p in &ir.instructions {
        if let Content::Text(text) = &p.content {
            if SYSTEM
                .iter()
                .any(|s| text.find(s).is_some_and(|i| offset + i <= 2048))
            {
                return true;
            }
            offset += text.len() + 1;
            if offset > 2048 {
                break;
            }
        }
    }
    ir.turns
        .iter()
        .rev()
        .find(|t| t.role == Role::User)
        .is_some_and(|t| {
            t.parts.iter().any(|p| {
                let Content::Text(text) = &p.content else {
                    return false;
                };
                leads(text, ASK)
                    || text
                        .trim_start()
                        .starts_with("Compact this conversation into a context summary:")
                        && text.contains("END OF CONVERSATION TO COMPACT.")
            })
        })
}

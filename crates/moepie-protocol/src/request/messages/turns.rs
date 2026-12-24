//! Translated histories need the original order of instructions, text and
//! results. Native byte repair would move reminders and flatten detached
//! results before we can read their references, images and error flag.
use super::{parts, string};
use crate::{ir::*, request::history::MISSING};
use serde_json::Value;
use std::collections::HashSet;

pub(super) fn decode(req: &mut Request, turns: &[Value], function_turns: bool) -> Option<()> {
    // The reference merges ordinary neighboring turns only when folding
    // inline instructions. Split calls are a single exchange either way.
    let inline = turns
        .iter()
        .any(|m| matches!(string(&m["role"]), "system" | "developer"));
    let mut replied = false;
    let mut batch = Batch::default();
    for m in turns {
        let content = m.get("content")?;
        let role = m["role"].as_str()?;
        if function_turns && !matches!(role, "system" | "developer") {
            // The reference omits image blocks without a source and treats
            // unknown roles as user input when building function turns.
            let filtered;
            let content =
                if let Some(blocks) = content.as_array().filter(|b| b.iter().any(empty_image)) {
                    filtered =
                        Value::Array(blocks.iter().filter(|b| !empty_image(b)).cloned().collect());
                    &filtered
                } else {
                    content
                };
            let blocks = parts(content, false)?;
            replied |= role == "assistant" || blocks.iter().any(is_result);
            req.push(
                if role == "assistant" {
                    Role::Assistant
                } else {
                    Role::User
                },
                blocks,
                inline,
            );
            continue;
        }
        match role {
            "system" | "developer" if replied => {
                if let Some(note) = super::super::reminder(content) {
                    if function_turns {
                        req.push(Role::User, vec![note], true);
                    } else {
                        batch.user.push(note);
                    }
                }
            }
            "system" | "developer" => req.instruction(content, false),
            "assistant" => {
                if !batch.user.is_empty() {
                    batch.finish(req, inline);
                }
                let blocks = parts(content, false)?;
                let split = !batch.calls.is_empty();
                for p in &blocks {
                    if let Content::Call { id, .. } = &p.content {
                        batch.calls.push(id.clone());
                    }
                }
                req.push(Role::Assistant, blocks, inline || split);
                replied = true;
            }
            "user" => {
                let blocks = parts(content, false)?;
                let has_results = blocks.iter().any(is_result);
                replied |= has_results
                    || blocks.iter().any(|p| {
                        matches!(
                            p.content,
                            Content::Call { .. } | Content::Thinking(_) | Content::Redacted(_)
                        )
                    });
                // Keep separate result messages for one batch together, but
                // never join two ordinary user messages on that account.
                if !has_results && !inline {
                    batch.finish(req, inline);
                }
                batch.user.extend(blocks);
                if batch.calls.is_empty() || !has_results {
                    batch.finish(req, inline);
                }
            }
            _ => return None,
        }
    }
    batch.finish(req, inline);
    Some(())
}

fn empty_image(block: &Value) -> bool {
    block["type"] == "image" && block["source"].is_null()
}

fn is_result(p: &Part) -> bool {
    matches!(p.content, Content::Result { .. })
}

#[derive(Default)]
struct Batch {
    calls: Vec<String>,
    user: Vec<Part>,
}

impl Batch {
    fn finish(&mut self, req: &mut Request, inline: bool) {
        if self.calls.is_empty() && !self.user.iter().any(is_result) {
            if !self.user.is_empty() {
                req.push(Role::User, std::mem::take(&mut self.user), inline);
            }
            return;
        }
        let mut open: HashSet<_> = self.calls.iter().map(String::as_str).collect();
        let mut seen = HashSet::new();
        let mut detached = Vec::new();
        self.user.retain_mut(|p| {
            let Content::Result {
                call_id,
                parts,
                failed,
            } = &mut p.content
            else {
                return true;
            };
            if !seen.insert(call_id.clone()) {
                return false;
            }
            if open.remove(call_id.as_str()) {
                return true;
            }
            if parts.is_empty() {
                parts.push(Content::Text("Tool result received.".into()).into());
            }
            if *failed {
                parts.insert(0, Content::Text("[Tool error]\n".into()).into());
            }
            detached.push(std::mem::take(parts));
            false
        });
        // A missing result closes the initial run of calls and answers,
        // before any reminder. Never fill a call that is answered later.
        let at = self.user.iter().take_while(|p| is_result(p)).count();
        let mut tail = self.user.split_off(at);
        for id in &self.calls {
            if open.remove(id.as_str()) {
                self.user.push(
                    Content::Result {
                        call_id: id.clone(),
                        parts: vec![Content::Text(MISSING.into()).into()],
                        failed: true,
                    }
                    .into(),
                );
            }
        }
        self.calls.clear();
        if detached.is_empty() {
            self.user.append(&mut tail);
        } else {
            let (answers, rest) = tail.into_iter().partition::<Vec<_>, _>(is_result);
            self.user.extend(answers);
            tail = rest;
        }
        if !self.user.is_empty() {
            req.push(Role::User, std::mem::take(&mut self.user), inline);
        }
        for parts in detached {
            req.push(Role::User, parts, false);
        }
        if !tail.is_empty() {
            req.push(Role::User, tail, false);
        }
    }
}

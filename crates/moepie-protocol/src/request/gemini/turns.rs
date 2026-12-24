//! Gemini accepts neighboring user turns but not user prose in a response
//! turn. Pair calls before adding the opening and closing user prompts.
use super::name;
use crate::{
    gemini::standard,
    ir::*,
    request::{encode::plain, history::MISSING},
    signature::SKIP,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

fn attachment(p: &Part) -> Option<Value> {
    let (mime, data, url) = match &p.content {
        Content::Image { url, .. } => {
            if let Some((mime, data)) = url.strip_prefix("data:").and_then(|s| s.split_once(',')) {
                (mime.trim_end_matches(";base64"), data, "")
            } else {
                (p.media_type.as_str(), "", url.as_str())
            }
        }
        Content::File {
            media_type,
            data,
            file_id,
        } => (media_type.as_str(), data.as_str(), file_id.as_str()),
        _ => return None,
    };
    if !data.is_empty() {
        Some(json!({"inlineData":{"mimeType":mime,"data":standard(data)}}))
    } else if !url.is_empty() {
        Some(json!({"fileData":{"mimeType":mime,"fileUri":url}}))
    } else {
        None
    }
}

fn signature(p: &Part) -> Option<&str> {
    p.signature
        .as_ref()
        .filter(|s| s.issuer == "gemini" && !s.data.is_empty())
        .map(|s| s.data.as_str())
}

fn answer(id: &str, tool: &str, failed: bool, text: &str) -> Value {
    let key = if failed { "error" } else { "output" };
    let mut fr = json!({"name":name(tool),"response":{(key):text}});
    if !id.is_empty() {
        fr["id"] = id.into();
    }
    json!({"functionResponse":fr})
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Kind {
    Model,
    User,
    Results,
}
#[derive(Default)]
struct Turns {
    groups: Vec<(Kind, Vec<Value>)>,
    pending: Vec<(String, String)>,
    answered: HashSet<String>,
    names: HashMap<String, String>,
}
impl Turns {
    fn push(&mut self, kind: Kind, parts: Vec<Value>) {
        if parts.is_empty() {
            return;
        }
        if let Some((_, last)) = self.groups.last_mut().filter(|(k, _)| *k == kind) {
            last.extend(parts);
        } else {
            self.groups.push((kind, parts));
        }
    }
    fn close(&mut self) {
        let mut missing: Vec<_> = self
            .pending
            .drain(..)
            .map(|(id, n)| answer(&id, &n, false, MISSING))
            .collect();
        if missing.is_empty() {
            return;
        }
        if let Some((Kind::Results, parts)) = self.groups.last_mut() {
            missing.append(parts);
            *parts = missing;
        } else {
            self.push(Kind::Results, missing);
        }
    }
    fn add(&mut self, i: usize, turn: &Turn, missing: &HashSet<(usize, usize)>) {
        let model = turn.role == Role::Assistant;
        let signed = turn
            .parts
            .iter()
            .any(|p| matches!(p.content, Content::Call { .. }) && signature(p).is_some());
        let mut spoken = Vec::new();
        let mut results = Vec::new();
        if model && self.groups.last().is_some_and(|(k, _)| *k != Kind::Model) {
            self.close();
        }
        for (j, p) in turn.parts.iter().enumerate() {
            let mut part = match &p.content {
                Content::Text(t) if !t.is_empty() || signature(p).is_some() => json!({"text":t}),
                Content::Call {
                    id,
                    name: tool,
                    arguments,
                } => {
                    self.names.insert(id.clone(), tool.clone());
                    if missing.contains(&(i, j)) {
                        self.pending.push((id.clone(), tool.clone()));
                    }
                    self.answered.remove(id);
                    let mut fc = json!({"name":name(tool),"args":arguments});
                    if !id.is_empty() {
                        fc["id"] = json!(id);
                    }
                    let mut part = json!({"functionCall":fc});
                    if !signed {
                        part["thoughtSignature"] = SKIP.into();
                    }
                    part
                }
                Content::Result {
                    call_id,
                    parts,
                    failed,
                } => {
                    if p.interrupted
                        || (!call_id.is_empty() && !self.answered.insert(call_id.clone()))
                    {
                        continue;
                    }
                    let tool = self.names.get(call_id).unwrap_or(&p.result_name);
                    results.push(answer(call_id, tool, *failed, &plain(parts)));
                    results.extend(parts.iter().filter_map(attachment));
                    continue;
                }
                _ => {
                    if let Some(a) = attachment(p) {
                        spoken.push(a);
                    }
                    continue;
                }
            };
            if let Some(sig) = signature(p) {
                part["thoughtSignature"] = sig.into();
            }
            spoken.push(part);
        }
        self.push(Kind::Results, results);
        if !model && !spoken.is_empty() {
            self.close();
        }
        self.push(if model { Kind::Model } else { Kind::User }, spoken);
    }
}

fn continuation(req: &Request, system: &str) -> &'static str {
    let summary = [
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
    let leads = |s: &str, patterns: &[&str]| {
        patterns
            .iter()
            .any(|p| s.find(p).is_some_and(|at| at <= 2048))
    };
    let last = req.turns.iter().rev().find(|m| m.role == Role::User);
    if leads(system, &summary)
        || last.is_some_and(|m| {
            m.parts.iter().any(|p| {
                let Content::Text(t) = &p.content else {
                    return false;
                };
                leads(
                    t,
                    &[
                        "Your task is to create a detailed summary of the conversation so far",
                        "You are performing a CONTEXT CHECKPOINT COMPACTION.",
                        "You are now given a task to compact this conversation context",
                        "Merge the previous summary with the new conversation.",
                        "Here is the full conversation to compact.",
                    ],
                ) || t
                    .trim()
                    .starts_with("Compact this conversation into a context summary:")
                    && t.contains("END OF CONVERSATION TO COMPACT.")
            })
        })
    {
        "Write the summary of the conversation above that the system prompt asks for."
    } else {
        "Continue."
    }
}

pub(super) fn encode(req: &Request, system: &str) -> Vec<Value> {
    let mut out = Turns::default();
    let missing = crate::request::history::unanswered(req, true);
    for (i, t) in req.turns.iter().enumerate() {
        out.add(i, t, &missing);
    }
    out.close();
    if matches!(out.groups.first(), Some((Kind::Model, _))) {
        out.groups.insert(
            0,
            (
                Kind::User,
                vec![json!({"text":"[Continuing from previous AI thoughts...]"})],
            ),
        );
    }
    if matches!(out.groups.last(), Some((Kind::Model, _))) {
        out.push(Kind::User, vec![json!({"text":continuation(req,system)})]);
    }
    out.groups
        .into_iter()
        .map(
            |(kind, parts)| json!({"role":if kind==Kind::Model{"model"}else{"user"},"parts":parts}),
        )
        .collect()
}

//! Gemini requests on Vertex. Core selects the partner protocol and URL.
use crate::{
    Protocol,
    chat::span,
    ir::{Content, Request},
    messages::{Fields, field},
    request, signature, wire,
};
use serde_json::{json, value::RawValue};
use std::collections::HashMap;

/// Pass the model's remaining levels and core's `catalog::nearest_effort`.
/// An unknown model accepts the common low to high range.
pub fn build(
    mut req: Request,
    model: &str,
    levels: &[String],
    nearest: for<'a> fn(&'a str, &'a [String]) -> &'a str,
) -> Vec<u8> {
    let id = model.to_ascii_lowercase();
    let off = req.thinking == Some(false);
    let mut level = req.effort.take().unwrap_or_default();
    if off {
        level = "minimal".into();
    }
    if !level.is_empty() {
        level = if !levels.is_empty() {
            if level == "ultra" {
                let offered: Vec<_> = levels.iter().filter(|s| *s != "ultra").cloned().collect();
                let want = request::normalized_effort(&level).expect("known effort");
                nearest(&want, &offered).into()
            } else {
                nearest(&level, levels).into()
            }
        } else {
            match level.as_str() {
                "low" | "medium" => level,
                "high" | "xhigh" | "max" | "ultra" => "high".into(),
                _ => "low".into(),
            }
        };
    }
    let requested = !level.is_empty() || req.thinking == Some(true);
    if id.starts_with("gemini-2.5-pro") || id.starts_with("gemini-2.5-flash") {
        // The shared Gemini encoder supplies the off budgets (Pro 128,
        // Flash 0). Of its positive budgets only 32000 can exceed a limit.
        if !off && id.starts_with("gemini-2.5-flash") && matches!(level.as_str(), "max" | "xhigh") {
            req.generation.insert(
                "thinkingConfig".into(),
                json!({"includeThoughts":true,"thinkingBudget":24576}),
            );
            req.thinking = None;
        } else if !level.is_empty() {
            req.effort = Some(level);
        } else if requested {
            req.thinking = None;
            req.generation
                .insert("thinkingConfig".into(), json!({"includeThoughts":true}));
        }
    } else {
        req.thinking = None;
        if requested && !id.starts_with("gemini-1") && !id.starts_with("gemini-2.0") {
            let mut config = json!({"includeThoughts":!off});
            if !level.is_empty() {
                config["thinkingLevel"] = level.into();
            }
            req.generation.insert("thinkingConfig".into(), config);
        }
    }
    request::upstream(&req, Protocol::Gemini, model)
}

fn refused(status: u16, message: &str) -> bool {
    status == 400
        && message
            .to_ascii_lowercase()
            .contains("invalid thought signature")
}

/// Work only on direct children of contents[].parts[]. Never reserialize
/// a client's tool arguments, function responses, schemas or media.
fn parts(body: &[u8], mut visit: impl FnMut(&RawValue, Fields<'_>)) {
    fn list<'a>(fields: &Fields<'a>, key: &str) -> Option<Vec<&'a RawValue>> {
        serde_json::from_str(fields.get(key)?.get()).ok()
    }
    let Ok(root) = serde_json::from_slice::<Fields>(body) else {
        return;
    };
    for content in list(&root, "contents").unwrap_or_default() {
        let Ok(turn) = serde_json::from_str::<Fields>(content.get()) else {
            continue;
        };
        for part in list(&turn, "parts").unwrap_or_default() {
            if let Ok(fields) = serde_json::from_str(part.get()) {
                visit(part, fields);
            }
        }
    }
}

pub fn restore_calls(body: Vec<u8>, mut load: impl FnMut(&str) -> Option<String>) -> Vec<u8> {
    if memchr::memmem::find(&body, b"__ts").is_none()
        && memchr::memmem::find(&body, b"\\u00").is_none()
    {
        return body;
    }
    let mut edits = vec![];
    let mut ids = HashMap::new();
    parts(&body, |part, fields| {
        for key in ["functionCall", "functionResponse"] {
            let Some(raw) = fields.get(key) else { continue };
            let Ok(call) = serde_json::from_str::<Fields>(raw.get()) else {
                continue;
            };
            let Some(id) = call.get("id") else { continue };
            let Some((name, sig)) = ids.entry(field(&call, "id")).or_insert_with_key(|id| {
                let (name, sig) = signature::unsigned_id(id, &mut load)?;
                Some((serde_json::to_vec(name).ok()?, sig))
            }) else {
                continue;
            };
            edits.push((span(&body, id), name.clone()));
            if key == "functionCall" {
                if let Some(raw) = fields.get("thoughtSignature") {
                    if matches!(raw.get(), "null" | "\"\"") {
                        edits.push((span(&body, raw), serde_json::to_vec(sig).expect("string")));
                    }
                } else {
                    let at = span(&body, part).end - 1;
                    edits.push((
                        at..at,
                        format!(r#","thoughtSignature":{}"#, json!(sig)).into_bytes(),
                    ));
                }
            }
        }
    });
    if edits.is_empty() {
        body
    } else {
        wire::apply(&body, edits)
    }
}

pub fn retry_calls(body: &[u8], status: u16, message: &str) -> Option<Vec<u8>> {
    if !refused(status, message) {
        return None;
    }
    let mut edits = vec![];
    parts(body, |_, fields| {
        if fields.contains_key("functionCall")
            && let Some(raw) = fields.get("thoughtSignature")
            && !matches!(
                field(&fields, "thoughtSignature").as_str(),
                "" | signature::SKIP
            )
        {
            edits.push((
                span(body, raw),
                serde_json::to_vec(signature::SKIP).expect("string"),
            ));
        }
    });
    (!edits.is_empty()).then(|| wire::apply(body, edits))
}

/// Only for a Vertex attempt, on a fresh per-attempt IR. The gateway owns
/// the retry limit. Text and thinking signatures belong to different parts.
pub fn strip_refused(req: &mut Request, status: u16, message: &str) -> bool {
    if !refused(status, message) {
        return false;
    }
    strip_call_signatures(req)
}

/// Replay an earlier refusal on a fresh translation of the same request.
pub fn strip_call_signatures(req: &mut Request) -> bool {
    let mut changed = false;
    for p in req.turns.iter_mut().flat_map(|t| &mut t.parts) {
        if matches!(p.content, Content::Call { .. })
            && p.signature
                .as_ref()
                .is_some_and(|s| s.issuer == "gemini" && !s.data.is_empty())
        {
            p.signature = None;
            changed = true;
        }
    }
    changed
}

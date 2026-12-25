//! Translated Gemini requests only. Core selects the partner protocol and URL.
use crate::{
    Protocol,
    ir::{Content, Request},
    request,
};
use serde_json::json;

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

/// Only for a Vertex attempt, on a fresh per-attempt IR. The gateway owns
/// the retry limit. Text and thinking signatures belong to different parts.
pub fn strip_refused(req: &mut Request, status: u16, message: &str) -> bool {
    if status != 400
        || !message
            .to_ascii_lowercase()
            .contains("invalid thought signature")
    {
        return false;
    }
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

//! Google account envelopes. The caller resolves the account and the sent
//! variant once. A wire alias only changes the model on the outer envelope.
mod reply;
mod written;
use super::antigravity;
use crate::{Protocol, ir::Request, request, wire};
pub use reply::Reply;
use serde_json::{Value, json, value::RawValue};

#[derive(Clone, Copy)]
pub enum Account<'a> {
    Gemini,
    Antigravity {
        tier: Option<&'a str>,
        prompt_as_written: bool,
    },
}

/// Consume a per-attempt IR, after restoring any stored signatures. The
/// project and authentication headers are transport facts added later.
pub fn build(mut req: Request, account: Account<'_>, sent: &str, wire_name: &str) -> Vec<u8> {
    let model = sent.to_ascii_lowercase();
    let claude = model.contains("claude");
    let levels = request::gemini::generation(&model) >= 3 || model.starts_with("gemini-pro-agent");
    req.generation.retain(|k, _| k == "imageConfig");
    if let Account::Antigravity {
        tier,
        prompt_as_written,
    } = account
    {
        antigravity::prepare(&mut req, prompt_as_written);
        if !claude {
            req.max_tokens = None;
        }
        if levels
            && let Some(level) = tier.filter(|v| !v.is_empty())
            && (req.effort.is_some() || req.thinking == Some(true))
        {
            req.effort = Some(level.into());
        }
    }
    // A catalog can fit an off request back to minimal. Gemini 3 text
    // models take low in that case, image variants can require high.
    match req.effort.as_deref() {
        Some("none" | "minimal") if !levels || !request::gemini::draws(sent) => {
            req.effort = Some("low".into())
        }
        Some("light") => req.effort = Some("low".into()),
        Some("extra_high" | "ultra") => req.effort = Some("max".into()),
        _ => (),
    }
    if claude {
        for p in req.turns.iter_mut().flat_map(|m| &mut m.parts) {
            p.signature = None;
        }
        if model.contains("thinking") {
            req.thinking = Some(true);
        }
    }
    let data = request::upstream(&req, Protocol::Gemini, sent);
    let mut body = wire::parse(&data, Protocol::Gemini).expect("encoded Gemini request");
    if let Some(system) = body.get_mut("systemInstruction") {
        system["role"] = "user".into();
    }
    if let Account::Antigravity { tier, .. } = account {
        antigravity::adapt(&mut body, claude);
        if levels
            && tier == Some("minimal")
            && body["generationConfig"]["thinkingConfig"]["thinkingLevel"].is_string()
        {
            body["generationConfig"]["thinkingConfig"]["thinkingLevel"] =
                if model.contains("flash") {
                    "minimal"
                } else {
                    "low"
                }
                .into();
        }
    }
    if claude && let Some(gen_config) = body.get_mut("generationConfig") {
        room_for_thinking(gen_config);
        if gen_config.as_object().is_some_and(|o| o.is_empty()) {
            body.as_object_mut().unwrap().remove("generationConfig");
        }
    }
    let data = wire::objects(&body, Protocol::Gemini).expect("validated arguments");
    let raw: &RawValue = serde_json::from_slice(&data).expect("Gemini object");
    #[derive(serde::Serialize)]
    struct Envelope<'a> {
        model: &'a str,
        request: &'a RawValue,
    }
    serde_json::to_vec(&Envelope {
        model: wire_name,
        request: raw,
    })
    .expect("account envelope")
}

fn room_for_thinking(gc: &mut Value) {
    let Some(budget) = gc["thinkingConfig"]["thinkingBudget"].as_u64() else {
        return;
    };
    match gc["maxOutputTokens"].as_u64() {
        None => gc["maxOutputTokens"] = json!(budget + 32000),
        Some(max) if max <= 1024 => {
            gc.as_object_mut().unwrap().remove("thinkingConfig");
        }
        Some(max) if max <= budget => gc["thinkingConfig"]["thinkingBudget"] = json!(max - 1),
        _ => (),
    }
}

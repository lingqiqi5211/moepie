//! Rules requiring information that a generic target encoder would discard.
use super::{
    body::remove,
    messages,
    vendor::{Rules, Vendor},
};
use crate::{
    Protocol, anthropic_model,
    ir::{Content, Part, Request, Role},
    signature, string,
};
use serde_json::{Value, json};
use std::collections::HashMap;

impl Rules<'_> {
    pub fn recalls(self, dest: Protocol, requested: &str) -> bool {
        dest == Protocol::Chat
            && (self.replay(dest)
                || Rules {
                    model: requested,
                    ..self
                }
                .replay(dest))
    }
    pub(crate) fn replay(self, dest: Protocol) -> bool {
        self.deepseek()
            && match dest {
                Protocol::Chat => self.vendor != Vendor::Mistral,
                Protocol::Messages => {
                    self.vendor != Vendor::Anthropic && !anthropic_model(self.model)
                }
                Protocol::Responses => {
                    !crate::vendor::excludes_reasoning_replay(self.host)
                        && self.model.to_ascii_lowercase().contains("deepseek")
                }
                _ => false,
            }
    }
    pub(crate) fn assistant(self, parts: &[Part], m: &mut Value) {
        if !self.replay(Protocol::Chat) && !matches!(self.vendor, Vendor::MiniMax | Vendor::Mistral)
        {
            return;
        }
        let text: String = parts
            .iter()
            .filter_map(|p| match &p.content {
                Content::Thinking(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        if text.is_empty() {
            return;
        }
        if self.vendor == Vendor::MiniMax {
            m["content"] = format!("<think>{text}</think>\n\n{}", string(&m["content"])).into();
        } else {
            m["reasoning_content"] = text.into();
        }
    }
    pub fn prepare(self, req: &mut Request, dest: Protocol) {
        let claude = anthropic_model(self.model);
        if dest != Protocol::Messages || !claude {
            let mut classifier = false;
            for p in &mut req.instructions {
                if let Content::Text(s) = &mut p.content {
                    let clean = messages::billing(s);
                    classifier |= messages::classifier(clean);
                    if clean != s {
                        *s = clean.into();
                    }
                }
            }
            if !claude && classifier && req.tools.is_empty() && req.turns.iter().any(|m|m.role==Role::User && m.parts.iter().any(|p|matches!(&p.content,Content::Text(t) if t.trim_start().starts_with("<transcript>")))) {
                if let Some(n @ 1..=2047)=req.max_tokens {req.max_tokens=Some(n+2048);}
                req.effort.get_or_insert_with(||"none".into());
            }
        }
        if dest == Protocol::Messages
            && self.vendor == Vendor::DeepSeek
            && req.effort.as_deref() == Some("medium")
        {
            req.effort = Some("high".into());
        }
    }
    pub fn prepare_zen_free(
        self,
        req: &mut Request,
        dest: Protocol,
        ctx: &super::zen_free::RequestContext<'_>,
    ) -> Option<super::zen_free::Plan> {
        if !self.is_zen_free(ctx.path, ctx.zero_cost) {
            return None;
        }
        self.prepare(req, dest);
        let plan = super::zen_free::rewrite_tools(req);
        super::zen_free::apply_prompt(req, self.model, ctx);
        Some(plan)
    }
    pub fn encode_zen_free(
        self,
        req: &Request,
        dest: Protocol,
        ctx: &super::zen_free::RequestContext<'_>,
    ) -> Vec<u8> {
        let encoded = crate::request::encode_for(req, dest, self);
        if dest == Protocol::Chat && self.is_zen_free(ctx.path, ctx.zero_cost) {
            super::zen_free::chat_body(&encoded, super::zen_free::output_limit(ctx.output_limit))
        } else {
            encoded
        }
    }
    pub(crate) fn chat_settings(self, req: &Request, v: &mut Value) {
        if !self.gemini_chat() {
            return;
        }
        if req.thinking == Some(false) {
            v["reasoning_effort"] = req.off_level.as_deref().unwrap_or("minimal").into();
            return;
        }
        if req.thinking != Some(true) || req.effort.as_deref() == Some("none") {
            return;
        }
        let mut cfg = json!({"include_thoughts":true});
        let level = match req.effort.as_deref() {
            Some("max" | "xhigh") => "high",
            Some(s) => s,
            None => "",
        };
        if matches!(level, "minimal" | "low" | "medium" | "high") {
            if self.model.to_ascii_lowercase().contains("gemini-2") {
                cfg["thinking_budget"] = match level {
                    "high" => 24576,
                    "medium" => 8192,
                    _ => 1024,
                }
                .into();
            } else {
                cfg["thinking_level"] = level.into();
            }
        }
        remove(v, &["reasoning_effort"]);
        v["extra_body"] = json!({"google":{"thinking_config":cfg}});
    }
    pub(crate) fn call(self, call: &mut Value, part: &Part) {
        if self.gemini_chat()
            && let Some(s) = part.signature.as_ref().filter(|s| s.issuer == "gemini")
        {
            call["extra_content"] = json!({"google":{"thought_signature":s.data}});
        }
    }
    pub fn signatures(
        self,
        body: Vec<u8>,
        mut load: impl FnMut(&str) -> Option<String>,
    ) -> Vec<u8> {
        if !self.gemini_chat() {
            return signature::strip_chat(body, load);
        }
        if memchr::memmem::find(&body, b"tool_calls").is_none() {
            return signature::strip_chat(body, load);
        }
        let Ok(mut v) = serde_json::from_slice::<Value>(&body) else {
            return body;
        };
        let Some(turns) = v.get_mut("messages").and_then(Value::as_array_mut) else {
            return body;
        };
        let mut known = HashMap::new();
        let mut strip = |id: &mut Value| {
            let s = id.as_str()?;
            let (name, sig) = known
                .entry(s.to_owned())
                .or_insert_with_key(|s| {
                    signature::unsigned_id(s, &mut load).map(|(k, s)| (k.to_owned(), s))
                })
                .as_ref()?;
            *id = name.clone().into();
            Some(sig.clone())
        };
        let mut changed = false;
        for m in turns {
            if let Some(id) = m.get_mut("tool_call_id") {
                changed |= strip(id).is_some();
            }
            if let Some(calls) = m.get_mut("tool_calls").and_then(Value::as_array_mut) {
                for c in &mut *calls {
                    if let Some(sig) = c.get_mut("id").and_then(&mut strip) {
                        changed = true;
                        if !signed(c) {
                            attach(c, &sig);
                        }
                    }
                }
                changed |= placeholders(calls);
            }
        }
        if changed {
            serde_json::to_vec(&v).expect("JSON")
        } else {
            body
        }
    }
}
fn signed(c: &Value) -> bool {
    let g = &c["extra_content"]["google"];
    !string(&g["thought_signature"]).is_empty() || !string(&g["thoughtSignature"]).is_empty()
}
fn attach(c: &mut Value, sig: &str) {
    if c.is_object()
        && (c["extra_content"].is_null() || c["extra_content"].is_object())
        && (c["extra_content"]["google"].is_null() || c["extra_content"]["google"].is_object())
    {
        c["extra_content"]["google"]["thought_signature"] = sig.into();
    }
}
pub(super) fn placeholders(calls: &mut [Value]) -> bool {
    if calls.is_empty() || calls.iter().any(signed) {
        return false;
    }
    for c in calls {
        attach(c, signature::SKIP);
    }
    true
}

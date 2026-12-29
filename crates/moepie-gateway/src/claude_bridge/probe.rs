//! Explicit local model tests. Reuse the pinned gateway and its ledger.
use crate::{Gateway, chat};
use axum::{body::to_bytes, http::HeaderMap};
use moepie_core::{
    accounts::claude::{self, ID},
    catalog::Kind,
    providers::probe::ResultRow,
};
use moepie_protocol::{
    Protocol,
    reply::{ReplyMeta, Translation},
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::{Instant, timeout_at};

const WAIT: Duration = Duration::from_secs(60);
const MAX_REPLY: usize = 256 * 1024;
const PREFIX: &str = "claude/";

impl Gateway {
    /// Invoke a local administrator's model test without opening a listener.
    #[doc(hidden)]
    pub async fn probe_claude(&self, models: &[String]) -> Vec<ResultRow> {
        let frame = self.pin();
        let generation = &frame.generation;
        let provider = generation.providers.get(ID);
        let defaults;
        let models = if models.is_empty() {
            let model = generation
                .catalog
                .listing(ID)
                .and_then(|listing| {
                    listing
                        .exposed
                        .iter()
                        .chain(&listing.available)
                        .find(|entry| {
                            entry.model.kind == Kind::Chat
                                && !generation.groups.model_disabled(ID, &entry.model.id)
                        })
                })
                .map(|entry| entry.model.id.as_str())
                .or_else(|| {
                    provider?
                        .models
                        .iter()
                        .find(|m| !generation.groups.model_disabled(ID, m))
                        .map(String::as_str)
                });
            defaults = [model.unwrap_or_default().to_owned()];
            &defaults
        } else {
            models
        };
        let allowed = self.identity.is_none()
            && provider.is_some_and(|p| !p.is_remote() && !crate::live::claude_switch_only(p))
            && claude::eligible(&generation.providers);
        let mut local = self.clone();
        local.claude_probe = true;
        local.caller = "provider-test".into();
        local.source = Arc::new(move || frame.clone());
        let deadline = Instant::now() + WAIT;
        let mut rows = Vec::with_capacity(models.len());
        for raw in models {
            let model = raw.strip_prefix(PREFIX).unwrap_or(raw);
            let start = Instant::now();
            let status = if !allowed {
                Some(503)
            } else if model.is_empty() || model.contains('/') || model.chars().any(char::is_control)
            {
                Some(400)
            } else if start >= deadline {
                Some(504)
            } else {
                Some(
                    timeout_at(deadline, one(local.clone(), model))
                        .await
                        .unwrap_or(504),
                )
            };
            rows.push(ResultRow {
                protocol: Some(Protocol::Messages),
                model: model.to_owned(),
                elapsed: start.elapsed(),
                status,
                available: status == Some(200),
            });
        }
        rows
    }
}

async fn one(gateway: Gateway, model: &str) -> u16 {
    let body = json!({"model": format!("{PREFIX}{model}"), "max_tokens": 16,
        "messages": [{"role": "user", "content": "Reply with OK."}]})
    .to_string();
    let input = moepie_protocol::chat::Request::parse(body.as_bytes())
        .expect("probe body has one model and message");
    let ask = chat::Ask {
        protocol: Protocol::Messages,
        model: &input.model,
        body: body.as_bytes(),
        headers: &HeaderMap::new(),
        socket_caller: None,
        stream: false,
        beta: false,
        input: Some(&input),
        purpose: chat::Purpose::Generate,
    };
    let response = chat::generate(gateway, ask, None).await;
    let status = response.status();
    if !status.is_success() {
        return status.as_u16();
    }
    let Ok(body) = to_bytes(response.into_body(), MAX_REPLY).await else {
        return 502;
    };
    if completed(&body, model) { 200 } else { 502 }
}

fn completed(body: &[u8], model: &str) -> bool {
    let mut translated = Vec::new();
    let parsed = serde_json::from_slice::<Value>(body).ok().or_else(|| {
        let mut decoder = Translation::new(
            Protocol::Messages,
            Protocol::Messages,
            ReplyMeta::new(model, "provider-test", 0),
            false,
        );
        decoder.read(Some(body), &mut translated).ok()?;
        decoder.read(None, &mut translated).ok()?;
        decoder.complete().then_some(())?;
        serde_json::from_slice(&translated).ok()
    });
    parsed.is_some_and(|reply| {
        reply["type"] == "message"
            && reply["content"].as_array().is_some_and(|parts| {
                parts.iter().any(|part| {
                    part["type"] == "text" && part["text"].as_str().is_some_and(|s| !s.is_empty())
                })
            })
    })
}

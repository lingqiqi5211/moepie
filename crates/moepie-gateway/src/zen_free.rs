//! Gateway-side OpenCode Zen free-model switch, catalog facts, local date,
//! per-caller-key session tables, and 429 limit explanations.
use crate::{ErrorDetail, lineage};
use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use moepie_core::{
    catalog::Entry,
    clock::{TimeZone, Timestamp},
    gateway_settings::GatewaySettings,
    outage::Vendor,
    providers::Provider,
};
use moepie_protocol::{
    Protocol,
    quirks::{Rules, zen_free},
};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
};

/// Default switch for OpenCode Zen free-model routing. Off: OpenCode refused
/// the one live request made for 0.2.0 with `429 FreeUsageLimitError`.
/// Can be overridden via `GatewaySettings::zen_free` without adding UI.
pub const ENABLED: bool = false;

pub(crate) const LIMIT: &str =
    "OpenCode free tier usage limit or restriction reached (not an API key error)";

/// Maximum distinct caller-key buckets retained per listener.
/// Each bucket owns a `zen_free::SessionTable` capped at `SESSION_KEEP` (1000)
/// sessions and traces; the entire map drops with `Listener`.
const CALLER_KEEP: usize = 256;

#[derive(Clone, Debug)]
pub(crate) struct CatalogFacts {
    pub zero_cost: bool,
    pub model_name: String,
    pub output_limit: Option<u64>,
    pub enabled: bool,
}

impl Default for CatalogFacts {
    fn default() -> Self {
        Self {
            zero_cost: false,
            model_name: String::new(),
            output_limit: None,
            enabled: ENABLED,
        }
    }
}

pub(crate) fn facts(entry: Option<&Entry>, settings: &GatewaySettings) -> CatalogFacts {
    CatalogFacts {
        zero_cost: entry.is_some_and(|e| e.zen_free),
        model_name: entry.map(|e| e.model.name.clone()).unwrap_or_default(),
        output_limit: entry
            .map(|e| u64::from(e.published_output()))
            .filter(|&n| n > 0),
        enabled: settings.zen_free.unwrap_or(ENABLED),
    }
}

pub(crate) fn disabled(provider: &Provider, protocol: Protocol) -> Box<Response> {
    let message = if provider.hide_identity {
        "this model is temporarily not supported"
    } else {
        "OpenCode Zen free models are temporarily not supported"
    };
    Box::new(crate::failure(
        StatusCode::NOT_IMPLEMENTED,
        message,
        protocol,
    ))
}

/// Calendar date in the machine's local time zone, derived from the injected clock.
pub(crate) fn local_date(now: Timestamp) -> zen_free::Date {
    let date = TimeZone::system().to_datetime(now).date();
    zen_free::Date {
        year: i32::from(date.year()),
        month: date.month() as u8,
        day: date.day() as u8,
    }
}

pub(crate) fn context<'a>(
    path: &'a str,
    facts: &'a CatalogFacts,
    now: Timestamp,
) -> zen_free::RequestContext<'a> {
    zen_free::RequestContext {
        path,
        model_name: &facts.model_name,
        date: local_date(now),
        env: zen_free::Environment::default(),
        output_limit: facts.output_limit,
        zero_cost: facts.zero_cost,
    }
}

pub(crate) struct SessionLookup<'a> {
    pub caller_key: &'a str,
    pub now_ms: u64,
    pub body: &'a [u8],
}

/// Per-caller-key OpenCode session and trace tables.
/// Key: stable gateway `key_id` (empty for local callers, never plaintext secrets).
/// Bounds: at most `CALLER_KEEP` (256) caller buckets (LRU), each holding at most
/// `SESSION_KEEP` (1000) sessions and traces. Dropped when `Listener` closes.
#[derive(Default)]
pub(crate) struct Sessions {
    tables: Mutex<CallerTables>,
}

#[derive(Default)]
struct CallerTables {
    map: HashMap<String, zen_free::SessionTable>,
    order: VecDeque<String>,
}

impl CallerTables {
    fn get_or_insert(&mut self, caller_key: &str) -> &mut zen_free::SessionTable {
        if self.map.contains_key(caller_key) {
            if let Some(pos) = self.order.iter().position(|k| k == caller_key) {
                let moved = self.order.remove(pos).expect("valid index");
                self.order.push_back(moved);
            }
            return self.map.get_mut(caller_key).expect("present entry");
        }
        if self.map.len() >= CALLER_KEEP
            && let Some(oldest) = self.order.pop_front()
        {
            self.map.remove(&oldest);
        }
        self.order.push_back(caller_key.to_owned());
        self.map.entry(caller_key.to_owned()).or_default()
    }
}

impl Sessions {
    pub(crate) fn headers(
        &self,
        rules: Rules<'_>,
        incoming: &HeaderMap,
        lookup: SessionLookup<'_>,
    ) -> Vec<(&'static str, String)> {
        let extracted = lineage::extract(rules, incoming, lookup.body);
        if !extracted.is_opencode {
            return rules.session_headers(&extracted.id, "", "", &crate::translate::identity().0);
        }
        let rand_id = random_bytes::<14>();
        let rand_parent = random_bytes::<14>();
        let rand_trace = random_bytes::<16>();
        let rand_span = random_bytes::<16>();
        let (ses_id, parent_ses, b3, traceparent) = {
            let mut guard = self.tables.lock().unwrap();
            let table = guard.get_or_insert(lookup.caller_key);
            let ses_id = table.session(&extracted.id, lookup.now_ms, rand_id);
            let parent_ses = if !extracted.parent.is_empty() && extracted.parent != extracted.id {
                table.session(&extracted.parent, lookup.now_ms, rand_parent)
            } else {
                String::new()
            };
            let (b3, traceparent) = table.trace(&ses_id, rand_trace, rand_span);
            (ses_id, parent_ses, b3, traceparent)
        };
        let mut out = rules.session_headers(
            &ses_id,
            &parent_ses,
            &extracted.project,
            &crate::translate::identity().0,
        );
        for (k, v) in &mut out {
            if *k == "b3" {
                *v = b3.clone();
            } else if *k == "traceparent" {
                *v = traceparent.clone();
            }
        }
        out
    }
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    let rng = SystemRandom::new();
    let _ = rng.fill(&mut out);
    out
}

/// Zen's own limit on free use, which another provider cannot speak for.
pub(crate) fn is_free_limit_error(provider: &Provider, body: &str) -> bool {
    [&provider.chat, &provider.responses, &provider.anthropic]
        .into_iter()
        .flatten()
        .filter_map(|url| url.host_str())
        .any(|host| Vendor::from_host(host) == Vendor::OpenCode)
        && body.to_ascii_lowercase().contains("freeusagelimiterror")
}

pub(crate) fn explain_free_limit(detail: &mut ErrorDetail) {
    if detail.kind.eq_ignore_ascii_case("authentication_error")
        || detail.kind.eq_ignore_ascii_case("permission_error")
    {
        detail.kind = "rate_limit_error".into();
    }
    let lower = detail.message.to_ascii_lowercase();
    if !lower.contains("opencode free tier") {
        detail.message = format!("{LIMIT}: {}", detail.message);
    }
}

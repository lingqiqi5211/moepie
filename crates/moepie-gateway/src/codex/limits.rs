//! Limits are observations. The account owner decides what to do with them.
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use futures_util::StreamExt;
use moepie_core::{
    allowance::Limit,
    clock::{Clock, Timestamp},
};
use moepie_protocol::sse;
use serde::Deserialize;
use serde_json::Value;
use std::{sync::Arc, time::Duration};

pub const EVENT: &str = "codex.rate_limits";
const WINDOWS: [&str; 2] = ["primary", "secondary"];

#[derive(Deserialize)]
struct Reading {
    used_percent: Option<f64>,
    window_minutes: Option<i64>,
    reset_at: Option<i64>,
    reset_after_seconds: Option<i64>,
}
impl Reading {
    fn limit(self, now: Timestamp) -> Option<Limit> {
        let minutes = u64::try_from(self.window_minutes?).ok()?;
        limit(
            self.used_percent?,
            minutes.checked_mul(60)?,
            self.reset_at,
            self.reset_after_seconds,
            now,
        )
    }
}

fn limit(
    used: f64,
    seconds: u64,
    at: Option<i64>,
    after: Option<i64>,
    now: Timestamp,
) -> Option<Limit> {
    if seconds == 0 || !used.is_finite() || used < 0.0 {
        return None;
    }
    let resets = if let Some(at) = at.filter(|&n| n > 0) {
        Timestamp::from_second(at).ok()
    } else {
        after
            .filter(|&s| s > 0)
            .and_then(|s| now.checked_add(Duration::from_secs(s as u64)).ok())
    };
    let name = if seconds.is_multiple_of(86400) {
        format!("{} days", seconds / 86400)
    } else if seconds.is_multiple_of(3600) {
        format!("{} hours", seconds / 3600)
    } else {
        "Allowance".to_owned()
    };
    Some(Limit {
        used,
        resets,
        span: Duration::from_secs(seconds),
        name,
        ..Default::default()
    })
}

pub struct Usage {
    pub plan: Option<String>,
    pub limits: Vec<Limit>,
    pub reset_cards: u32,
}

#[derive(Deserialize)]
struct PaidCredits {
    #[serde(default)]
    has_credits: bool,
    #[serde(default)]
    unlimited: bool,
    balance: Option<Value>,
}

impl PaidCredits {
    fn available(&self) -> bool {
        let balance = self.balance.as_ref().and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str()?.trim().parse::<f64>().ok())
        });
        self.unlimited || self.has_credits && balance.is_none_or(|n| n > 0.)
    }
}

pub fn usage(body: &[u8], now: Timestamp) -> Option<Usage> {
    #[derive(Deserialize)]
    struct Snapshot {
        plan_type: Option<String>,
        rate_limit: Windows,
        credits: Option<PaidCredits>,
        rate_limit_reset_credits: Option<ResetCards>,
    }
    #[derive(Deserialize)]
    struct ResetCards {
        available_count: Option<u32>,
    }
    #[derive(Deserialize)]
    struct Windows {
        primary_window: Option<Window>,
        secondary_window: Option<Window>,
    }
    #[derive(Deserialize)]
    struct Window {
        used_percent: f64,
        limit_window_seconds: u64,
        reset_at: Option<i64>,
        reset_after_seconds: Option<i64>,
    }
    let data: Snapshot = serde_json::from_slice(body).ok()?;
    let plan = data.plan_type.filter(|p| {
        !p.is_empty()
            && p.len() <= 60
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    });
    let credits = data.credits.is_some_and(|c| c.available());
    let limits = [
        data.rate_limit.primary_window,
        data.rate_limit.secondary_window,
    ]
    .into_iter()
    .flatten()
    .filter_map(|w| {
        limit(
            w.used_percent,
            w.limit_window_seconds,
            w.reset_at,
            w.reset_after_seconds,
            now,
        )
        .map(|mut limit| {
            limit.credits = credits;
            limit
        })
    })
    .collect();
    Some(Usage {
        plan,
        limits,
        reset_cards: data
            .rate_limit_reset_credits
            .and_then(|cards| cards.available_count)
            .unwrap_or_default(),
    })
}

pub fn headers(h: &HeaderMap, now: Timestamp) -> Vec<Limit> {
    WINDOWS
        .into_iter()
        .filter_map(|which| {
            let field = |key: &str| {
                h.get(format!("x-codex-{which}-{key}"))?
                    .to_str()
                    .ok()
                    .map(str::trim)
            };
            Reading {
                used_percent: field("used-percent")?.parse().ok(),
                window_minutes: field("window-minutes")?.parse().ok(),
                reset_at: field("reset-at").and_then(|v| v.parse().ok()),
                reset_after_seconds: field("reset-after-seconds").and_then(|v| v.parse().ok()),
            }
            .limit(now)
        })
        .collect()
}

pub fn event(data: &[u8], now: Timestamp) -> Vec<Limit> {
    #[derive(Deserialize)]
    struct Windows {
        primary: Option<Reading>,
        secondary: Option<Reading>,
    }
    #[derive(Deserialize)]
    struct Event {
        r#type: String,
        metered_limit_name: Option<String>,
        rate_limits: Windows,
    }
    let Ok(ev) = serde_json::from_slice::<Event>(data) else {
        return vec![];
    };
    let meter = ev.metered_limit_name.as_deref().unwrap_or_default().trim();
    if ev.r#type != EVENT || (!meter.is_empty() && !meter.eq_ignore_ascii_case("codex")) {
        return vec![];
    }
    [ev.rate_limits.primary, ev.rate_limits.secondary]
        .into_iter()
        .flatten()
        .filter_map(|r| r.limit(now))
        .collect()
}

pub fn fill(h: &mut HeaderMap, v: &Value) {
    let name = v["metered_limit_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| v["limit_name"].as_str())
        .unwrap_or_default()
        .trim()
        .to_lowercase()
        .replace('_', "-");
    let name = if name.is_empty() { "codex" } else { &name };
    let mut set = |key: &str, value: &str| {
        if !value.is_empty()
            && h.get(key).is_none_or(HeaderValue::is_empty)
            && let (Ok(key), Ok(value)) = (HeaderName::try_from(key), HeaderValue::try_from(value))
        {
            h.insert(key, value);
        }
    };
    if let Some(plan) = v["plan_type"].as_str() {
        set("x-codex-plan-type", plan);
    }
    for which in WINDOWS {
        for key in [
            "used_percent",
            "window_minutes",
            "reset_at",
            "reset_after_seconds",
        ] {
            if let Some(n) = v["rate_limits"][which][key].as_f64() {
                set(
                    &format!("x-{name}-{which}-{}", key.replace('_', "-")),
                    &n.to_string(),
                );
            }
        }
    }
    for key in ["has_credits", "unlimited"] {
        if let Some(b) = v["credits"][key].as_bool() {
            set(
                &format!("x-codex-credits-{}", key.replace('_', "-")),
                if b { "True" } else { "False" },
            );
        }
    }
    match &v["credits"]["balance"] {
        Value::Null => (),
        Value::String(s) => set("x-codex-credits-balance", s),
        b => set("x-codex-credits-balance", &b.to_string()),
    }
}

// Bound the partial line, including a single very large transport chunk.
const SCAN: usize = 64 << 10;
#[derive(Default)]
pub struct Tap {
    line: Vec<u8>,
    done: bool,
}
impl Tap {
    pub fn read(&mut self, chunk: &[u8], now: Timestamp) -> Vec<Limit> {
        if self.done {
            return vec![];
        }
        for part in chunk.split_inclusive(|&c| c == b'\n') {
            if self.line.len() + part.len() > SCAN {
                self.done = true;
                self.line = Vec::new();
                break;
            }
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                let data = sse::event(self.line.trim_ascii(), sse::Format::Joined).data;
                if data
                    .windows(EVENT.len() + 2)
                    .any(|w| w == br#""codex.rate_limits""#)
                {
                    self.done = true;
                    let limits = event(&data, now);
                    self.line = Vec::new();
                    return limits;
                }
                self.line.clear();
            }
        }
        vec![]
    }
}

/// Call only for a Codex account. Note headers even on an HTTP error and
/// inspect successful chunks as the consumer reads them, without read-ahead.
pub fn observe(
    mut reply: reqwest::Response,
    clock: Arc<dyn Clock>,
    mut note: impl FnMut(Vec<Limit>) + Send + 'static,
) -> reqwest::Response {
    let initial = headers(reply.headers(), clock.now());
    if !initial.is_empty() {
        note(initial);
    }
    if !reply.status().is_success() {
        return reply;
    }
    let mut out = axum::http::Response::new(reqwest::Body::default());
    *out.status_mut() = reply.status();
    *out.version_mut() = reply.version();
    *out.headers_mut() = std::mem::take(reply.headers_mut());
    *out.extensions_mut() = std::mem::take(reply.extensions_mut());
    let mut tap = Tap::default();
    let stream = reply.bytes_stream().inspect(move |piece| {
        if !tap.done
            && let Ok(chunk) = piece
        {
            let limits = tap.read(chunk, clock.now());
            if !limits.is_empty() {
                note(limits);
            }
        }
    });
    *out.body_mut() = reqwest::Body::wrap_stream(stream);
    out.into()
}

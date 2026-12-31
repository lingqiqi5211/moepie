//! Source and ownership of readings made with API keys.
pub mod account;
mod identity;
mod plan;
mod redaction;
mod source;
pub mod stepfun;
mod wallet;

use super::{Card, Failure, Window};
use crate::{allowance, clock::Timestamp};
use serde_json::Value;
use std::time::Duration;

pub use identity::{Ownership, history_owner, kept_owner, key_owner, key_tag, reading_owners};
pub use plan::CommandPlan;
pub use redaction::{public_label, scrub_card, scrub_value};
pub use source::{Source, balance_notice};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Kind {
    Plan,
    Balance,
}

impl Kind {
    pub const ALL: [Self; 2] = [Self::Plan, Self::Balance];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Balance => "balance",
        }
    }
}

pub fn allowance(card: &Card, now: Timestamp) -> allowance::Allowance {
    let windows = card.windows.iter().map(|w| allowance::Window {
        limit: allowance::Limit {
            used: w.used,
            resets: w.resets_at,
            span: w.named_span(),
            model: w.model.to_lowercase(),
            amount: w.amount,
            of: w.limit,
            unit: w.unit.clone(),
            name: w.name.clone(),
            runs_out: w.runs_out_at,
            credits: w.credits,
            balance: w.balance,
            ..Default::default()
        },
        aside: w.aside || w.unlimited,
        text: w.text,
        reset_secs: w.reset_secs,
        ..Default::default()
    });
    allowance::Allowance::from_windows(windows.collect(), now)
}

/// A local estimate can shorten before a vendor-confirmed cycle restarts.
pub struct Renewal {
    pub shortened: bool,
    pub restarted: bool,
}

impl Renewal {
    pub(super) fn between(
        old: &Card,
        was_at: Timestamp,
        card: &Card,
        now: Timestamp,
        share: f64,
    ) -> Option<Self> {
        if old.windows.is_empty() || old.as_of.is_some() || !old.error.is_empty() {
            return None;
        }
        let before = allowance(old, was_at);
        let after = allowance(card, now);
        let shortened = before.full("", share, now) > after.full("", share, now);
        // A lower usage reading alone must never cancel Retry-After. We need
        // the same window, full on the last successful read, in a new cycle.
        let restarted = before.limits.iter().any(|was| {
            was.used >= share
                && was.resets.is_some_and(|reset| {
                    reset > was_at
                        && after.limits.iter().any(|limit| {
                            limit.name == was.name
                                && limit.model == was.model
                                && (reset <= now || limit.resets > Some(reset))
                        })
                })
        });
        (shortened || restarted).then_some(Self {
            shortened,
            restarted,
        })
    }
}

pub(super) fn valid_amount(n: f64) -> bool {
    n.abs() <= 1e100
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.trim().parse::<f64>().ok())
        .filter(|n| valid_amount(*n))
}

fn time(v: &Value) -> Option<Timestamp> {
    v.as_str().and_then(|s| s.parse().ok()).or_else(|| {
        let n = number(v)?;
        if n <= 0. {
            return None;
        }
        let ms = if n < 1e11 { n * 1000. } else { n };
        Timestamp::from_millisecond(ms as i64).ok()
    })
}

fn count(name: &str, used: f64, limit: f64) -> Window {
    Window {
        name: name.into(),
        used: (used / limit * 100.).clamp(0., 100.),
        amount: used.max(0.),
        limit,
        ..Window::default()
    }
}

fn percent(name: &str, used: f64, hours: u64, resets_at: Option<Timestamp>) -> Window {
    Window {
        name: name.into(),
        used: used.clamp(0., 100.),
        span: Duration::from_secs(hours.saturating_mul(3600)),
        resets_at,
        ..Window::default()
    }
}

fn rows(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default().trim()
}

fn currency(s: &str) -> &str {
    match s {
        "CNY" => "¥",
        "USD" | "" => "$",
        "EUR" => "€",
        "GBP" => "£",
        _ => s,
    }
}

fn money(sign: &str, n: f64) -> String {
    let n = if n == 0. { 0. } else { n };
    format!("{sign}{n:.2}")
}

fn cmd_total(v: &Value) -> Option<(f64, f64)> {
    let monthly = number(&v["monthlyCredits"]);
    let added = number(&v["purchasedCredits"]);
    let free = number(&v["freeCredits"]);
    let total = [monthly, added, free]
        .into_iter()
        .flatten()
        .map(|n| n.max(0.));
    (total.clone().next().is_some()).then(|| (monthly.unwrap_or(0.).max(0.), total.sum()))
}

//! Usage, balance and reset alerts with marks compatible with 0.1.x.
mod monitor;
pub use monitor::Monitor;

use super::{Card, Window, key::valid_amount};
use crate::clock::Timestamp;
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    sync::LazyLock,
    time::Duration,
};

const SAME_RUN: Duration = Duration::from_secs(10 * 60);
const KEEP_MARK: Duration = Duration::from_secs(40 * 24 * 3600);
const DAY: Duration = Duration::from_secs(24 * 3600);
const WEEK: Duration = Duration::from_secs(7 * 24 * 3600);
const MODEL_SPAN: Duration = Duration::from_secs(5 * 3600);
const REMINDER_UNDER: f64 = 85.0;

static AMOUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-?\d[\d,]*(?:\.\d+)?").expect("balance amount"));

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Thresholds {
    pub usage_percent: i32,
    pub balance: f64,
    pub reminder: Duration,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Alert {
    pub provider: String,
    pub name: String,
    pub user: String,
    pub window: String,
    pub used: f64,
    pub resets_at: Option<Timestamp>,
    pub balance: String,
    /// Empty for usage and balance alerts, otherwise "renews" or "expires".
    pub kind: &'static str,
    pub credits: i64,
}

impl Alert {
    fn for_card(card: &Card) -> Self {
        Self {
            provider: card.provider.clone(),
            name: card.name.clone(),
            user: card.user.clone(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Marks(BTreeMap<String, Mark>);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Mark {
    #[serde(with = "super::time")]
    at: Timestamp,
    #[serde(
        default,
        with = "super::optional_time",
        skip_serializing_if = "Option::is_none"
    )]
    until: Option<Timestamp>,
}

impl Marks {
    fn evaluate(&mut self, cards: &[Card], settings: Thresholds, now: Timestamp) -> Vec<Alert> {
        let mut alerts = self.usage_and_balance(cards, settings, now);
        if !settings.reminder.is_zero() {
            alerts.extend(self.reminders(cards, settings.reminder, now));
        }
        alerts
    }

    fn usage_and_balance(
        &mut self,
        cards: &[Card],
        settings: Thresholds,
        now: Timestamp,
    ) -> Vec<Alert> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut unread = Vec::new();

        for card in cards {
            let prefix = prefix(card);
            if unread_card(card) {
                unread.push(prefix);
                continue;
            }

            for window in alert_windows(card) {
                let name = window_name(window);
                let key = format!("{prefix}w|{name}|{}", window.model);
                seen.insert(key.clone());
                if settings.usage_percent <= 0 || window.used < f64::from(settings.usage_percent) {
                    self.0.remove(&key);
                    continue;
                }
                if !window.used.is_finite() {
                    continue;
                }
                let reset = window.absolute_reset(now);
                if self.mark_run(key, now, reset) {
                    out.push(Alert {
                        window: name,
                        used: window.used,
                        resets_at: reset,
                        ..Alert::for_card(card)
                    });
                }
            }

            if !card.balance.is_empty() {
                let key = format!("{prefix}b");
                seen.insert(key.clone());
                if let Some(alert) = self.balance_alert(card, key, settings.balance, now) {
                    out.push(alert);
                }
            }
        }

        self.0.retain(|key, mark| {
            mark.at >= now
                || now.duration_since(mark.at).unsigned_abs() <= KEEP_MARK
                || seen.contains(key)
                || unread.iter().any(|prefix| key.starts_with(prefix.as_str()))
        });

        out
    }

    fn balance_alert(
        &mut self,
        card: &Card,
        key: String,
        threshold: f64,
        now: Timestamp,
    ) -> Option<Alert> {
        let amount = balance_number(&card.balance)?;
        if threshold <= 0.0 || amount > threshold {
            self.0.remove(&key);
            return None;
        }
        let Entry::Vacant(entry) = self.0.entry(key) else {
            return None;
        };
        entry.insert(Mark {
            at: now,
            until: None,
        });
        Some(Alert {
            balance: card.balance.clone(),
            ..Alert::for_card(card)
        })
    }

    fn reminders(&mut self, cards: &[Card], lead: Duration, now: Timestamp) -> Vec<Alert> {
        let mut out = Vec::new();
        for card in cards.iter().filter(|card| !unread_card(card)) {
            let prefix = prefix(card);
            for window in alert_windows(card) {
                if window.span < DAY || !window.used.is_finite() || window.used >= REMINDER_UNDER {
                    continue;
                }
                let Some(at) = window.absolute_reset(now) else {
                    continue;
                };
                let name = window_name(window);
                let key = format!("{prefix}r|{name}|{}", window.model);
                if self.mark_reminder(key, now, at, lead) {
                    out.push(Alert {
                        window: name,
                        used: window.used,
                        resets_at: Some(at),
                        kind: "renews",
                        ..Alert::for_card(card)
                    });
                }
            }

            if let Some(resets) = &card.resets
                && resets.count > 0
                && let Some(at) = resets.until
                && self.mark_reminder(format!("{prefix}c"), now, at, lead)
            {
                out.push(Alert {
                    resets_at: Some(at),
                    kind: "expires",
                    credits: resets.count,
                    ..Alert::for_card(card)
                });
            }
        }
        out
    }

    fn mark_reminder(
        &mut self,
        key: String,
        now: Timestamp,
        at: Timestamp,
        lead: Duration,
    ) -> bool {
        at > now
            && at.duration_since(now).unsigned_abs() <= lead
            && self.mark_run(key, now, Some(at))
    }

    fn mark_run(&mut self, key: String, now: Timestamp, until: Option<Timestamp>) -> bool {
        if self
            .0
            .get(&key)
            .is_some_and(|mark| same_run(mark.until, until))
        {
            return false;
        }
        self.0.insert(key, Mark { at: now, until });
        true
    }
}

fn prefix(card: &Card) -> String {
    format!("{}|{}|", card.provider, card.user)
}

fn unread_card(card: &Card) -> bool {
    !card.error.is_empty() || card.as_of.is_some()
}

fn same_run(before: Option<Timestamp>, after: Option<Timestamp>) -> bool {
    match (before, after) {
        (Some(before), Some(after)) => before.duration_since(after).unsigned_abs() < SAME_RUN,
        (None, None) => true,
        _ => false,
    }
}

pub(super) fn pooled_windows(windows: &[Window]) -> impl Iterator<Item = &Window> {
    windows.iter().filter(|window| {
        if window.pool.is_empty() || window.model.is_empty() {
            return true;
        }
        let span = if window.span.is_zero() {
            MODEL_SPAN
        } else {
            window.span
        };
        !windows
            .iter()
            .any(|pool| pool.pool == window.pool && pool.model.is_empty() && pool.span == span)
    })
}

fn alert_windows(card: &Card) -> impl Iterator<Item = &Window> {
    pooled_windows(&card.windows)
        .filter(|window| !window.aside || !window.pool.is_empty() && window.span == WEEK)
}

fn window_name(window: &Window) -> String {
    if window.model.is_empty() {
        window.line()
    } else {
        window.name.clone()
    }
}

pub(super) fn balance_number(text: &str) -> Option<f64> {
    if text.contains('%') {
        return None;
    }
    let matched = AMOUNT.find(text)?;
    let mut amount: f64 = matched.as_str().replace(',', "").parse().ok()?;
    match text[matched.end()..].trim_start().chars().next() {
        Some('k' | 'K') => amount *= 1e3,
        Some('M') => amount *= 1e6,
        _ => {}
    }
    valid_amount(amount).then_some(amount)
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/quota_alerts.rs"]
mod tests;

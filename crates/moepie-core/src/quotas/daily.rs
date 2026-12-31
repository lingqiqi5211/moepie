//! Daily credits recorded from successive subscription readings.

mod file;
use super::{Card, DailyCredits, DayCredits, Window};
use crate::clock::{TimeZone, Timestamp};
pub(super) use file::{Journal, save};
use jiff::{ToSpan, civil::Date};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    sync::LazyLock,
    time::Duration,
};

const KEEP_DAYS: i32 = 400;
const SHOW_DAYS: i32 = 120;
const LEGACY_WINDOW: &str = "Credits";

static DISPLAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\s*([$¥￥€])?\s*([\d.,]*\d(?:e[+-]?\d+)?)\s*([kmb]\b|万|亿)?\s*/\s*([$¥￥€])?\s*([\d.,]*\d(?:e[+-]?\d+)?)\s*([kmb]\b|万|亿)?\s*(.*?)\s*$",
    )
    .expect("daily credits display expression")
});

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Book(BTreeMap<String, Account>);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Account {
    #[serde(
        default,
        rename = "accountId",
        skip_serializing_if = "String::is_empty"
    )]
    owner: String,
    #[serde(flatten)]
    other: BTreeMap<String, serde_json::Value>,
    since: String,
    last: Reading,
    #[serde(
        default,
        deserialize_with = "super::null_default",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    days: BTreeMap<String, f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Reading {
    used: f64,
    total: f64,
    #[serde(with = "super::time")]
    at: Timestamp,
}

impl Account {
    fn record(&mut self, day: &str, next: Reading) -> bool {
        if next.at < self.last.at || next == self.last {
            return false;
        }

        let delta = next.used - self.last.used;
        if delta > 0.0 {
            let sum = self.days.get(day).copied().unwrap_or_default() + delta;
            if sum.is_finite() {
                let cents = sum * 100.0;
                let used = if cents.is_finite() {
                    cents.round() / 100.0
                } else {
                    sum
                };
                self.days.insert(day.to_owned(), used);
            }
        }

        self.last = next;
        true
    }
}

impl Book {
    fn record(&mut self, card: &Card, owner: &str, at: Timestamp, zone: &TimeZone) -> bool {
        if !card.error.is_empty() || card.as_of.is_some() {
            return false;
        }
        let date = zone.to_datetime(at).date();
        let day = date.to_string();
        let prefix = account_key(card);
        let mut changed = false;
        for credit in recordable_windows(card) {
            let name = credit.name();
            let key = format!("{prefix}|{name}");
            if name == LEGACY_WINDOW
                && !self.0.contains_key(&key)
                && let Some(old) = self.0.remove(&prefix)
            {
                self.0.insert(key.clone(), old);
                changed = true;
            }
            let next = Reading {
                used: credit.used,
                total: credit.total,
                at,
            };
            let mut entry = self.0.entry(key);
            if let Entry::Occupied(ref mut e) = entry {
                let account = e.get_mut();
                if account.last.at > at {
                    continue;
                }
                if account.owner.is_empty() || account.owner == owner {
                    if account.owner.is_empty() {
                        account.owner = owner.to_owned();
                        changed = true;
                    }
                    changed |= account.record(&day, next);
                    continue;
                }
            }
            // A different seat now owns this display name. It starts a new baseline.
            entry.insert_entry(Account {
                owner: owner.to_owned(),
                since: day.clone(),
                last: next,
                days: BTreeMap::new(),
                other: BTreeMap::new(),
            });
            changed = true;
        }
        if changed && let Some(cut) = cutoff(date, KEEP_DAYS) {
            for account in self.0.values_mut() {
                account.days.retain(|day, _| day >= &cut);
            }
        }
        changed
    }

    fn project(&self, card: &mut Card, owner: &str, now: Timestamp, zone: &TimeZone) {
        let prefix = account_key(card);
        let cut = cutoff(zone.to_datetime(now).date(), SHOW_DAYS);
        let mut rows = credit_windows(card)
            .filter_map(|credit| self.project_window(&prefix, owner, credit, cut.as_deref()));
        let Some(first) = rows.next() else {
            return;
        };
        let more = rows.map(Some).collect();
        card.daily = Some(first);
        card.more_daily = more;
    }

    fn project_window(
        &self,
        prefix: &str,
        owner: &str,
        credit: CreditWindow<'_>,
        cut: Option<&str>,
    ) -> Option<DailyCredits> {
        let name = credit.name();
        let account = self.0.get(&format!("{prefix}|{name}")).or_else(|| {
            if name == LEGACY_WINDOW {
                self.0.get(prefix)
            } else {
                None
            }
        })?;
        if !account.owner.is_empty() && account.owner != owner {
            return None;
        }
        let days = account
            .days
            .iter()
            .filter(|(day, used)| **used > 0.0 && cut.is_none_or(|cut| day.as_str() >= cut))
            .map(|(day, used)| DayCredits {
                day: day.clone(),
                used: *used,
            })
            .collect();

        Some(DailyCredits {
            since: account.since.clone(),
            days,
            window: name.to_owned(),
            unit: if credit.unit == "credits" {
                String::new()
            } else {
                credit.unit.to_owned()
            },
        })
    }
}

fn cutoff(date: Date, days: i32) -> Option<String> {
    date.checked_sub(days.days())
        .ok()
        .map(|cut| cut.to_string())
}

fn account_key(card: &Card) -> String {
    // Go's strings.ToLower uses a simple, context-free mapping per rune.
    let user: String = card
        .user
        .chars()
        .map(|ch| ch.to_lowercase().next().unwrap_or(ch))
        .collect();
    format!("{}|{user}", card.provider)
}

struct CreditWindow<'a> {
    window: &'a Window,
    unit: &'static str,
    used: f64,
    total: f64,
}

impl<'a> CreditWindow<'a> {
    fn name(&self) -> &'a str {
        self.window.name.as_str()
    }

    fn from_window(window: &'a Window) -> Option<Self> {
        if window.unlimited || window.text || !window.family.is_empty() {
            return None;
        }

        let (used, total, shown) = if window.limit > 0.0 {
            let shown = if window.unit.is_empty() {
                display_amounts(&window.display).and_then(|(_, _, unit)| unit)
            } else {
                None
            };
            (window.amount, window.limit, shown)
        } else {
            display_amounts(&window.display)?
        };
        let label = if window.unit.is_empty() {
            shown.unwrap_or(&window.name)
        } else {
            &window.unit
        };
        let unit = credit_unit(label)?;

        (super::key::valid_amount(used)
            && used >= 0.0
            && super::key::valid_amount(total)
            && total > 0.0)
            .then_some(Self {
                window,
                unit,
                used,
                total,
            })
    }
}

fn credit_windows(card: &Card) -> impl Iterator<Item = CreditWindow<'_>> {
    let mut seen = BTreeSet::new();
    card.windows
        .iter()
        .filter_map(CreditWindow::from_window)
        .filter(move |credit| seen.insert(credit.name()))
}

fn recordable_windows(card: &Card) -> Vec<CreditWindow<'_>> {
    let mut windows: Vec<_> = credit_windows(card).collect();
    if windows.iter().any(|credit| !credit.window.aside) {
        windows.retain(|credit| !credit.window.aside);
    }

    let mut longest: BTreeMap<_, Duration> = BTreeMap::new();
    for credit in &windows {
        let span = longest.entry(credit.unit).or_default();
        *span = (*span).max(credit.window.span);
    }
    windows.retain(|credit| {
        credit.window.span.is_zero() || credit.window.span == longest[credit.unit]
    });
    windows
}

fn credit_unit(label: &str) -> Option<&'static str> {
    let label = label.trim().to_lowercase();
    match label.as_str() {
        "$" | "usd" | "us$" | "dollar" | "dollars" => Some("usd"),
        "¥" | "￥" | "cny" | "rmb" | "元" | "yuan" => Some("cny"),
        "€" | "eur" | "euro" | "euros" => Some("eur"),
        _ if ["credit", "积分", "積分", "点数"]
            .iter()
            .any(|word| label.contains(*word)) =>
        {
            Some("credits")
        }
        _ => None,
    }
}

fn display_amounts(display: &str) -> Option<(f64, f64, Option<&str>)> {
    let text = display.split_once('·').map_or(display, |(text, _)| text);
    let fields = DISPLAY.captures(text)?;
    let used = display_number(&fields[2], fields.get(3).map_or("", |m| m.as_str()))?;
    let total = display_number(&fields[5], fields.get(6).map_or("", |m| m.as_str()))?;
    let unit = fields
        .get(1)
        .or_else(|| fields.get(4))
        .or_else(|| fields.get(7).filter(|m| !m.as_str().is_empty()))
        .map(|m| m.as_str());
    Some((used, total, unit))
}

fn display_number(text: &str, scale: &str) -> Option<f64> {
    let number: f64 = text.replace(',', "").parse().ok()?;
    let scaled = number
        * match scale {
            "k" | "K" => 1e3,
            "m" | "M" => 1e6,
            "b" | "B" => 1e9,
            "万" => 1e4,
            "亿" => 1e8,
            _ => 1.0,
        };
    scaled.is_finite().then_some(scaled)
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/quota_daily.rs"]
mod tests;

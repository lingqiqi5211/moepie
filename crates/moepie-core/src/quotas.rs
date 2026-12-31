//! Public quota readings and the legacy snapshot and history files.
mod history;
pub mod key;
mod public;
mod store;

pub use history::{Point, RETENTION};
pub use public::*;
pub use store::{KeyClaim, LocatedCard, ReadAttempt, SeatCard, SeatRead, StaleKey, Store};

use crate::clock::Timestamp;
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::LazyLock, time::Duration};

fn zero(value: &f64) -> bool {
    *value == 0.0
}
fn no(value: &bool) -> bool {
    !value
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Temporary,
    Deferred,
    Unauthorized,
    Unavailable,
    Plugin,
}
impl Failure {
    pub fn http(status: u16) -> Self {
        match status {
            401 | 403 => Self::Unauthorized,
            408 | 429 | 500..=599 => Self::Temporary,
            _ => Self::Unavailable,
        }
    }

    fn fallback(self) -> bool {
        matches!(self, Self::Temporary | Self::Deferred)
    }

    fn message(self) -> &'static str {
        match self {
            Self::Temporary => "quota reading temporarily unavailable",
            Self::Deferred => "quota reading deferred",
            Self::Unauthorized => "quota sign-in refused",
            Self::Unavailable => "quota reading unavailable",
            Self::Plugin => "plugin quota reading failed",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Card {
    pub provider: String,
    pub name: String,
    pub icon: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub user: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub plan: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub access_sku: String,
    #[serde(deserialize_with = "null_default")]
    pub windows: Vec<Window>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub balance: String,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub balance_parts: Vec<BalancePart>,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub balance_split: Vec<BalancePart>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balance_trend: Option<BalanceTrend>,
    #[serde(skip)]
    pub wide_balance: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub shared_balance: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub renew: String,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(skip_serializing_if = "no")]
    pub plugin_error: bool,
    #[serde(skip_serializing_if = "no")]
    pub needs_access_key: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub see_at: String,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub as_of: Option<Timestamp>,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub read_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "no")]
    pub read_deferred: bool,
    #[serde(skip_serializing_if = "no")]
    pub held: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets: Option<ResetCredits>,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub resets_used: Vec<ResetUse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily: Option<DailyCredits>,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub more_daily: Vec<Option<DailyCredits>>,
    #[serde(skip_serializing_if = "no")]
    pub checkins: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub checkin_by: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkin: Option<Checkin>,
    #[serde(skip_serializing_if = "no")]
    pub checkin_off: bool,
    #[serde(skip_serializing_if = "no")]
    pub off: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub from: String,
    #[serde(skip_serializing, deserialize_with = "present")]
    pub gateway_key: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub alias: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub seat: String,
    #[serde(skip_serializing_if = "no")]
    pub named: bool,
    #[serde(skip)]
    pub ephemeral: bool,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub last_served_at: Option<Timestamp>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Window {
    pub name: String,
    pub used: f64,
    #[serde(skip_serializing_if = "no")]
    pub unlimited: bool,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<Timestamp>,
    #[serde(
        deserialize_with = "nonnegative",
        skip_serializing_if = "is_zero_seconds"
    )]
    pub reset_secs: u64,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub not_read_since: Option<Timestamp>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub display: String,
    #[serde(skip_serializing_if = "no")]
    pub text: bool,
    #[serde(skip_serializing_if = "zero")]
    pub amount: f64,
    #[serde(skip_serializing_if = "zero")]
    pub limit: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub unit: String,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub runs_out_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "zero")]
    pub runs_out: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balance: Option<f64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub family: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pool: String,
    #[serde(skip_serializing_if = "no")]
    pub credits: bool,
    #[serde(skip_serializing_if = "no")]
    pub capped: bool,
    #[serde(skip_serializing_if = "no")]
    pub caps_some: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cap_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub holds: Option<WindowHolds>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub holds_why: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routed: Option<WindowRouted>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spend: Option<WindowSpend>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub spend_why: String,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tray_kind: String,
    #[serde(skip)]
    pub span: Duration,
    #[serde(skip)]
    pub model: String,
    #[serde(skip)]
    pub aside: bool,
    #[serde(skip)]
    pub sampled: Option<Timestamp>,
}
fn null_default<'de, T: Deserialize<'de> + Default, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

fn nonnegative<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    let n = null_default::<i64, _>(d)?;
    Ok(u64::try_from(n).unwrap_or_default())
}

fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Option::<serde::de::IgnoredAny>::deserialize(d).map(|value| value.is_some())
}

fn is_zero_seconds(secs: &u64) -> bool {
    *secs == 0
}

impl Window {
    fn absolute_reset(&self, now: Timestamp) -> Option<Timestamp> {
        self.resets_at.or_else(|| {
            (self.reset_secs > 0)
                .then(|| now.checked_add(Duration::from_secs(self.reset_secs)).ok())
                .flatten()
        })
    }

    fn named_span(&self) -> Duration {
        static SPAN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)([0-9]+)[ \t]*-?[ \t]*(h|hr|hour|d|day|w|wk|week|month)s?\b")
                .expect("quota span expression")
        });
        if !self.span.is_zero() {
            return self.span;
        }
        let name = self.name.to_lowercase();
        if let Some(parts) = SPAN.captures(&name) {
            let days = match &parts[2] {
                "h" | "hr" | "hour" => 3600,
                "d" | "day" => 86400,
                "w" | "wk" | "week" => 7 * 86400,
                _ => 30 * 86400,
            };
            let seconds = parts[1]
                .parse::<u64>()
                .unwrap_or_default()
                .saturating_mul(days);
            if seconds > 0 {
                return Duration::from_secs(seconds);
            }
        }
        let days = [("daily", 1), ("weekly", 7), ("monthly", 30)]
            .iter()
            .find(|(word, _)| name.contains(word))
            .map_or(0, |(_, days)| *days);
        Duration::from_secs(days * 86400)
    }

    fn line(&self) -> String {
        if self.pool.is_empty() {
            self.name.clone()
        } else {
            format!("{} · {}", self.pool, self.name)
        }
    }

    fn report(&self, now: Timestamp) -> Value {
        let mut row = json!(self);
        let map = row.as_object_mut().expect("quota window object");
        for key in [
            "resetSecs",
            "family",
            "credits",
            "capped",
            "capsSome",
            "capId",
            "startsAt",
            "trayKind",
        ] {
            map.remove(key);
        }
        map.insert(
            "name".into(),
            json!(if !self.pool.is_empty() && self.model.is_empty() {
                self.line()
            } else {
                self.name.clone()
            }),
        );
        map.insert("remaining".into(), json!((100.0 - self.used).max(0.0)));
        if let Some(reset) = self.absolute_reset(now) {
            map.insert("resetsAt".into(), json!(reset.to_string()));
        }
        row
    }
}

impl Card {
    pub fn sanitize_error(&mut self) {
        const MESSAGES: [Failure; 5] = [
            Failure::Temporary,
            Failure::Deferred,
            Failure::Unauthorized,
            Failure::Unavailable,
            Failure::Plugin,
        ];
        if !self.error.is_empty() && !MESSAGES.iter().any(|status| status.message() == self.error) {
            self.error = Failure::Unavailable.message().into();
        }
        for part in self.balance_parts.iter_mut().chain(&mut self.balance_split) {
            if !part.error.is_empty() {
                part.error = Failure::Unavailable.message().into();
            }
        }
    }

    pub fn report(&self, now: Timestamp) -> Value {
        let mut row = json!(self);
        let map = row.as_object_mut().expect("quota card object");
        for key in [
            "icon",
            "accessSku",
            "held",
            "off",
            "named",
            "pluginError",
            "balanceParts",
            "balanceTrend",
            "needsAccessKey",
            "seeAt",
            "daily",
            "moreDaily",
            "checkins",
            "checkinBy",
            "checkin",
            "checkinOff",
        ] {
            map.remove(key);
        }
        let windows: Vec<_> = self
            .windows
            .iter()
            .filter(|window| {
                let span = if window.span.is_zero() {
                    Duration::from_secs(5 * 3600)
                } else {
                    window.span
                };
                window.pool.is_empty()
                    || window.model.is_empty()
                    || !self.windows.iter().any(|pool| {
                        pool.pool == window.pool && pool.model.is_empty() && pool.span == span
                    })
            })
            .map(|w| w.report(now))
            .collect();
        map.insert("windows".into(), json!(windows));
        row
    }

    fn elapsed(&mut self, at: Timestamp, now: Timestamp) {
        let mut expired_hold = false;
        let mut active_hold = false;
        for w in &mut self.windows {
            if let Some(reset) = w.resets_at.filter(|&t| t <= now) {
                expired_hold |= w.used >= 100.0 && !w.aside && !w.unlimited && !w.credits;
                if reset > w.sampled.unwrap_or(at) {
                    w.not_read_since = Some(reset);
                }
                w.used = 0.0;
                w.resets_at = None;
            } else {
                active_hold |= w.used >= 100.0 && !w.aside && !w.unlimited && !w.credits;
            }
        }
        self.held &= !expired_hold || active_hold;
    }
}

pub fn user_key(user: &str) -> String {
    user.trim().to_lowercase()
}

mod time {
    use super::Timestamp;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(at: &Timestamp, output: S) -> Result<S::Ok, S::Error> {
        output.collect_str(at)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Timestamp, D::Error> {
        String::deserialize(input)?
            .parse()
            .map_err(D::Error::custom)
    }
}

mod optional_time {
    use super::Timestamp;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(at: &Option<Timestamp>, output: S) -> Result<S::Ok, S::Error> {
        match at {
            Some(at) => super::time::serialize(at, output),
            None => output.serialize_none(),
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Timestamp>, D::Error> {
        Option::<String>::deserialize(input)?
            .map(|s| s.parse().map_err(D::Error::custom))
            .transpose()
    }
}

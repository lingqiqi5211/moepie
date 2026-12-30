//! Codex maintenance policy. Configuration is read from the legacy settings
//! document and is never written by a maintenance worker.
mod journal;
mod warm;

pub use journal::{Journal, Redeem, ResetOutcome, ResetReason, ResetRequest};
pub use warm::{WarmAttempt, WarmObservation, WarmPlan, WarmState};

use crate::{
    allowance::{Allowance, Limit},
    clock::Timestamp,
    fs_store,
};
use jiff::civil::Time;
use serde::Deserialize;
use std::{collections::BTreeMap, io, path::Path, time::Duration};

pub const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const DEFAULT_LEAD: i64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credits {
    On,
    Last,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Warmup {
    #[default]
    Off,
    Week,
    All,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    codex_warmup: Option<String>,
    codex_warm_at: Option<String>,
    codex_warm_ats: Option<Vec<String>>,
    codex_warm_at_of: Option<BTreeMap<String, String>>,
    codex_auto_reset: Option<Vec<String>>,
    codex_auto_reset_only: Option<BTreeMap<String, String>>,
    codex_reset_lead: Option<i64>,
    codex_no_credits: Option<Vec<String>>,
    codex_credits_last: Option<Vec<String>>,
}

impl Settings {
    pub fn read(root: &Path) -> io::Result<Self> {
        let Some(bytes) = fs_store::read(&root.join("settings.json"))? else {
            return Ok(Self::default());
        };
        Ok(serde_json::from_slice(
            bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
        )?)
    }

    pub fn credits(&self, user: &str) -> Credits {
        if contains(&self.codex_no_credits, user) {
            Credits::Off
        } else if contains(&self.codex_credits_last, user) {
            Credits::Last
        } else {
            Credits::On
        }
    }

    pub fn resets(&self, user: &str, reason: ResetReason) -> bool {
        if !contains(&self.codex_auto_reset, user) {
            return false;
        }
        match lookup(&self.codex_auto_reset_only, user) {
            Some("week") => reason == ResetReason::Week,
            Some("expiring") => reason == ResetReason::Expiring,
            _ => true,
        }
    }

    pub fn lead(&self) -> Duration {
        let minutes = self.codex_reset_lead.filter(|n| (15..=1440).contains(n));
        Duration::from_secs(minutes.unwrap_or(DEFAULT_LEAD) as u64 * 60)
    }

    fn warmup(&self) -> Warmup {
        match self.codex_warmup.as_deref() {
            Some("week") => Warmup::Week,
            Some("all") => Warmup::All,
            _ => Warmup::Off,
        }
    }

    fn times(&self, user: &str) -> Vec<Time> {
        if let Some(time) = lookup(&self.codex_warm_at_of, user) {
            return parse_time(time).into_iter().collect();
        }
        let mut times: Vec<_> = self
            .codex_warm_ats
            .iter()
            .flatten()
            .filter_map(|t| parse_time(t))
            .collect();
        if times.is_empty() {
            times.extend(self.codex_warm_at.as_deref().and_then(parse_time));
        }
        times.sort_unstable();
        times.dedup();
        times
    }

    pub fn warms(&self, user: &str) -> bool {
        self.warmup() != Warmup::Off || !self.times(user).is_empty()
    }

    pub fn daily_start_passed(
        &self,
        user: &str,
        zone: &crate::clock::TimeZone,
        after: Timestamp,
        now: Timestamp,
    ) -> bool {
        warm::starts(&self.times(user), zone, now)
            .0
            .is_some_and(|(at, _)| at > after)
    }
}

fn contains(values: &Option<Vec<String>>, user: &str) -> bool {
    !user.trim().is_empty()
        && values
            .iter()
            .flatten()
            .any(|id| id.trim().eq_ignore_ascii_case(user.trim()))
}

fn lookup<'a>(values: &'a Option<BTreeMap<String, String>>, user: &str) -> Option<&'a str> {
    values.as_ref()?.iter().find_map(|(key, value)| {
        key.trim()
            .eq_ignore_ascii_case(user.trim())
            .then_some(value.as_str())
    })
}

fn parse_time(text: &str) -> Option<Time> {
    let (hour, minute) = text.trim().split_once(':')?;
    if hour.is_empty() || hour.len() > 2 || minute.len() != 2 {
        return None;
    }
    Time::new(hour.parse().ok()?, minute.parse().ok()?, 0, 0).ok()
}

pub fn window(limit: &Limit) -> bool {
    !limit.partial
        && limit.span > Duration::ZERO
        && limit.model.is_empty()
        && limit.matches.is_none()
}

pub fn spent_week(limits: &[Limit], now: Timestamp) -> Option<Timestamp> {
    limits
        .iter()
        .filter(|l| window(l) && l.span >= DAY && l.used >= 100.)
        .filter_map(|l| l.resets.filter(|&end| end > now))
        .min()
}

pub fn next_expiry_read(now: Timestamp, end: Timestamp, lead: Duration) -> Duration {
    let near = (lead + Duration::from_secs(1800)).max(Duration::from_secs(3600));
    let near = end.checked_sub(near).unwrap_or(Timestamp::MIN);
    if near <= now {
        Duration::from_secs(300)
    } else {
        let max = Duration::from_secs(1800);
        Duration::try_from(near.duration_since(now))
            .unwrap_or(max)
            .min(max)
    }
}

pub fn expiry_allowance(
    limits: Vec<Limit>,
    ends: Option<Timestamp>,
    lead: Duration,
    now: Timestamp,
) -> Allowance {
    let used = limits
        .iter()
        .any(|l| window(l) && l.used > 0. && l.resets.is_none_or(|t| t > now));
    Allowance {
        limits,
        window_scope: None,
        reset_runs_out: ends.filter(|t| used && *t > now),
        reset_lead: lead,
    }
}

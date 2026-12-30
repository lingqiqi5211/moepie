//! Reads and writes the 0.1.x warm-up document. A claim is an atomic
//! compare-and-replace of one account's observations. It is saved before
//! sending, so an interrupted request cannot be sent again on restart.
use super::{DAY, Settings, Warmup, journal, window};
use crate::{
    allowance::Limit,
    clock::{TimeZone, Timestamp},
    fs_store::{self, Access},
};
use jiff::civil::Time;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, path::Path, time::Duration};

const SLACK: Duration = Duration::from_secs(10 * 60);
const DAILY_SLACK: Duration = Duration::from_secs(60 * 60);
const RETRY: Duration = Duration::from_secs(15 * 60);
const MAX_RETRY: Duration = Duration::from_secs(4 * 60 * 60);
const MAX_FAILURES: u8 = 3;

type Windows = BTreeMap<String, Seen>;
type Document = BTreeMap<String, Windows>;

#[derive(Clone, Default, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Seen {
    #[serde(with = "stamp", skip_serializing_if = "Option::is_none")]
    resets_at: Option<Timestamp>,
    used: f64,
    #[serde(with = "stamp", skip_serializing_if = "Option::is_none")]
    warmed: Option<Timestamp>,
    #[serde(skip_serializing_if = "is_false")]
    pending: bool,
    #[serde(skip_serializing_if = "is_zero")]
    failed: u8,
    #[serde(skip_serializing_if = "String::is_empty")]
    daily: String,
    #[serde(skip_serializing_if = "is_zero")]
    idle: u8,
    #[serde(with = "stamp", skip_serializing_if = "Option::is_none")]
    retry: Option<Timestamp>,
}

fn is_false(value: &bool) -> bool {
    !value
}
fn is_zero(value: &u8) -> bool {
    *value == 0
}

mod stamp {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        value: &Option<Timestamp>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_some(&value.map(|t| t.to_string()))
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        input: D,
    ) -> Result<Option<Timestamp>, D::Error> {
        Option::<String>::deserialize(input)?
            .filter(|s| s != "0001-01-01T00:00:00Z")
            .map(|s| s.parse().map_err(serde::de::Error::custom))
            .transpose()
    }
}

pub struct WarmState<'a> {
    root: &'a Path,
}

pub struct WarmObservation {
    user: String,
    windows: Windows,
}

pub struct WarmPlan {
    user: String,
    before: Windows,
    observed: Windows,
    due: BTreeMap<String, Due>,
    now: Timestamp,
}

struct Due {
    span: Duration,
    idle: bool,
    on_reset: bool,
    daily: Option<String>,
}

pub struct WarmAttempt {
    plan: WarmPlan,
    reserved: Windows,
}

impl<'a> WarmState<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self { root }
    }

    pub fn observe(&self, user: &str) -> io::Result<WarmObservation> {
        let user = user.trim().to_lowercase();
        let windows = self.load()?.remove(&user).unwrap_or_default();
        Ok(WarmObservation { user, windows })
    }

    pub fn plan_observed(
        &self,
        prior: WarmObservation,
        limits: &[Limit],
        settings: &Settings,
        (now, zone): (Timestamp, &TimeZone),
    ) -> WarmPlan {
        let mut output = WarmPlan {
            user: prior.user,
            observed: prior.windows.clone(),
            before: prior.windows,
            due: BTreeMap::new(),
            now,
        };
        let blocked = limits
            .iter()
            .any(|l| window(l) && l.used >= 100. && l.resets.is_none_or(|at| at > now));
        output.check(limits, settings, zone, blocked);
        output
    }

    fn file(&self) -> std::path::PathBuf {
        self.root.join("codex-warmup.json")
    }

    fn load(&self) -> io::Result<Document> {
        Ok(journal::read(&self.file())?.unwrap_or_default())
    }

    fn replace(&self, user: &str, before: &Windows, next: &Windows) -> io::Result<bool> {
        if before == next {
            return Ok(false);
        }
        let file = self.file();
        let _lock = journal::lock(&file)?;
        let mut doc = self.load()?;
        let entry = doc.entry(user.into()).or_default();
        if entry != before {
            return Ok(false);
        }
        *entry = next.clone();
        fs_store::write_atomic(&file, &serde_json::to_vec(&doc)?, Access::Private)?;
        Ok(true)
    }

    pub fn reserve(&self, plan: WarmPlan) -> io::Result<Option<WarmAttempt>> {
        if plan.due.is_empty() {
            self.replace(&plan.user, &plan.before, &plan.observed)?;
            return Ok(None);
        }
        let mut reserved = plan.observed.clone();
        for (name, due) in &plan.due {
            let row = reserved.entry(name.clone()).or_default();
            row.warmed = Some(plan.now);
            row.pending = false;
            row.idle = row.idle.max(1);
            row.retry = plan.now.checked_add(due.span).ok();
            if let Some(daily) = &due.daily {
                row.daily.clone_from(daily);
            }
        }
        if self.replace(&plan.user, &plan.before, &reserved)? {
            Ok(Some(WarmAttempt { plan, reserved }))
        } else {
            Ok(None)
        }
    }

    /// Finish only a known result for this claim. Ambiguous transport failure
    /// retains the full-window reservation. `None` cancels an unsent request.
    pub fn finish(&self, attempt: WarmAttempt, success: Option<bool>) -> io::Result<()> {
        let WarmAttempt { plan, reserved } = attempt;
        let next = match success {
            Some(success) => plan.after(success),
            None => plan.before.clone(),
        };
        self.replace(&plan.user, &reserved, &next)?;
        Ok(())
    }
}

impl WarmPlan {
    pub fn is_due(&self) -> bool {
        !self.due.is_empty()
    }

    fn check(&mut self, limits: &[Limit], settings: &Settings, zone: &TimeZone, blocked: bool) {
        let times = settings.times(&self.user);
        let (latest, next) = starts(&times, zone, self.now);
        let mut wait = false;
        for limit in limits.iter().filter(|l| window(l) && !l.name.is_empty()) {
            let short = limit.span < DAY;
            let on_reset = match settings.warmup() {
                Warmup::All => true,
                Warmup::Week => !short,
                Warmup::Off => false,
            };
            if !on_reset && !(short && !times.is_empty()) {
                continue;
            }
            let prior = self.before.get(&limit.name).cloned().unwrap_or_default();
            if prior.retry.is_some_and(|at| at > self.now)
                && prior.warmed.and_then(|t| t.checked_add(limit.span).ok()) == prior.retry
            {
                continue; // a request may still have started this window
            }
            let current = current(limit, self.now);
            if blocked {
                if current.used >= 100. {
                    self.observed.insert(
                        limit.name.clone(),
                        Seen {
                            resets_at: current.resets_at,
                            used: current.used,
                            idle: 0,
                            retry: None,
                            ..prior
                        },
                    );
                }
                continue;
            }
            let idle = idle(&current, limit.span, self.now);
            let daily = latest
                .as_ref()
                .filter(|(at, key)| {
                    short
                        && idle
                        && !had(&prior.daily, key)
                        && self.now <= at.checked_add(DAILY_SLACK).unwrap_or(*at)
                })
                .map(|(_, key)| key.clone());
            let held = short
                && idle
                && daily.is_none()
                && next
                    .is_some_and(|at| self.now.checked_add(limit.span).is_ok_and(|end| at < end));
            wait |= held;
            let reset = on_reset && !held && reset_due(&prior, &current, limit.span, self.now);
            if reset || daily.is_some() {
                self.due.insert(
                    limit.name.clone(),
                    Due {
                        span: limit.span,
                        idle,
                        on_reset: reset,
                        daily,
                    },
                );
            }
            if !held {
                self.observed.insert(
                    limit.name.clone(),
                    Seen {
                        resets_at: current.resets_at,
                        used: current.used,
                        idle: if idle { prior.idle } else { 0 },
                        retry: if idle { prior.retry } else { None },
                        ..prior
                    },
                );
            }
        }
        if wait {
            self.due.retain(|name, d| {
                if d.span < DAY {
                    return true;
                }
                if let Some(before) = self.before.get(name) {
                    self.observed.insert(name.clone(), before.clone());
                } else {
                    self.observed.remove(name);
                }
                false
            });
        }
    }

    fn after(&self, success: bool) -> Windows {
        let mut output = self.observed.clone();
        for (name, due) in &self.due {
            let prior = self.before.get(name).cloned().unwrap_or_default();
            let row = output.entry(name.clone()).or_default();
            if success {
                row.warmed = Some(self.now);
                row.pending = false;
                row.failed = 0;
                if let Some(daily) = &due.daily {
                    row.daily.clone_from(daily);
                }
            } else if due.on_reset {
                let failed = prior.failed.saturating_add(1);
                if failed < MAX_FAILURES {
                    *row = Seen {
                        pending: true,
                        failed,
                        ..prior
                    };
                    continue;
                }
                row.failed = 0;
                row.pending = false;
            }
            if due.on_reset && due.idle {
                row.idle = prior.idle.saturating_add(1);
                let delay = (RETRY * (1 << prior.idle.min(8))).min(MAX_RETRY);
                row.retry = self.now.checked_add(delay).ok();
            }
        }
        output
    }
}

fn current(limit: &Limit, now: Timestamp) -> Seen {
    if limit.resets.is_some_and(|at| at <= now) {
        return Seen::default();
    }
    Seen {
        resets_at: limit.resets,
        used: limit.used,
        ..Seen::default()
    }
}

fn idle(cur: &Seen, span: Duration, now: Timestamp) -> bool {
    cur.used == 0.
        && cur.resets_at.is_none_or(|at| {
            now.checked_add(span.saturating_sub(SLACK))
                .is_ok_and(|near| at >= near)
        })
}

fn reset_due(prior: &Seen, cur: &Seen, span: Duration, now: Timestamp) -> bool {
    let idle = idle(cur, span, now);
    if prior.pending {
        return true;
    }
    if prior.idle > 0 && idle {
        return prior.retry.is_none_or(|at| at <= now);
    }
    if prior.used - cur.used >= 1. {
        return true;
    }
    if !idle {
        return false;
    }
    if let Some(old) = prior.resets_at {
        return old <= now
            || cur.resets_at.is_none_or(|at| {
                old.checked_add(SLACK).is_ok_and(|later| at >= later)
                    && prior
                        .warmed
                        .is_none_or(|w| w.checked_add(span + SLACK).is_ok_and(|end| at >= end))
            });
    }
    prior.used == 0. && prior.retry.is_none_or(|at| at <= now)
}

fn had(last: &str, key: &str) -> bool {
    last == key
        || last.len() == 10 && key.starts_with(last) && key.as_bytes().get(10) == Some(&b' ')
}

pub(super) fn starts(
    times: &[Time],
    zone: &TimeZone,
    now: Timestamp,
) -> (Option<(Timestamp, String)>, Option<Timestamp>) {
    let today = zone.to_datetime(now).date();
    let dates = [today.yesterday().ok(), Some(today), today.tomorrow().ok()];
    let candidates = dates.into_iter().flatten().flat_map(|day| {
        times.iter().filter_map(move |time| {
            let stamp = zone.to_timestamp(day.to_datetime(*time)).ok()?;
            Some((
                stamp,
                format!("{day} {:02}:{:02}", time.hour(), time.minute()),
            ))
        })
    });
    let mut latest = None;
    let mut next = None;
    for (at, key) in candidates {
        if at <= now && latest.as_ref().is_none_or(|(t, _)| at > *t) {
            latest = Some((at, key));
        } else if at > now && next.is_none_or(|t| at < t) {
            next = Some(at);
        }
    }
    (latest, next)
}

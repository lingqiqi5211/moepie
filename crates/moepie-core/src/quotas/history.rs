mod legacy;

use super::{Card, Window, user_key};
use crate::clock::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

pub const RETENTION: Duration = Duration::from_secs(45 * 86400);
const MAX_POINTS: usize = 6000;
const SLACK: i64 = 300;
const MAX_GLITCH_POINTS: usize = 4;
const MAX_GLITCH_SECONDS: i64 = 1800;

pub(super) type Lines = BTreeMap<String, Vec<Point>>;
#[derive(Clone, Default)]
pub(super) struct History {
    pub(super) lines: BTreeMap<String, Lines>,
    unreadable: Arc<legacy::Unreadable>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Point {
    #[serde(with = "super::time")]
    pub at: Timestamp,
    pub left: f64,
    #[serde(
        default,
        with = "super::optional_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub start: Option<Timestamp>,
    #[serde(
        default,
        with = "super::optional_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub resets_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "super::zero")]
    pub limit: f64,
}

pub(super) fn records_share(w: &Window) -> bool {
    !w.unlimited
        && !w.text
        && (!w.aside || !w.pool.is_empty())
        && w.balance.is_none()
        && w.family.is_empty()
        && w.not_read_since.is_none()
        && !w.name.is_empty()
        && w.used.is_finite()
}

fn seconds(from: Timestamp, to: Timestamp) -> i64 {
    to.as_second() - from.as_second()
}
impl Point {
    pub(super) fn of(w: &Window, at: Timestamp, now: Timestamp) -> Self {
        let reset = w.absolute_reset(now);
        let span = w.named_span();
        let trim = |t: Timestamp| Timestamp::from_second(t.as_second()).expect("valid timestamp");
        Self {
            at: trim(at),
            left: ((100.0 - w.used).clamp(0.0, 100.0) * 100.0).round() / 100.0,
            start: reset.and_then(|t| {
                (!span.is_zero())
                    .then(|| trim(t).checked_sub(span).ok())
                    .flatten()
            }),
            resets_at: reset.map(trim),
            limit: if reset.is_none() && w.limit.is_finite() {
                w.limit.max(0.0)
            } else {
                0.0
            },
        }
    }

    pub fn starts_cycle_after(self, a: Self) -> bool {
        let (ar, br) = match (a.resets_at, self.resets_at) {
            (Some(ar), Some(br)) => (ar, br),
            (None, None) => return self.left > a.left + 5.0,
            _ => return true,
        };
        if ar <= self.at {
            return true;
        }
        let moved = seconds(ar, br);
        let elapsed = seconds(a.at, self.at);
        let rolling = moved > 0 && (moved - elapsed).abs() <= SLACK;
        (!rolling && moved.abs() <= SLACK && self.left > a.left + 5.0)
            || moved > elapsed + SLACK
            || moved < -SLACK
    }

    fn same_fixed_cycle(self, earlier: Self) -> bool {
        earlier.resets_at.zip(self.resets_at).is_some_and(|(a, b)| {
            a > self.at && seconds(a, b).abs() <= SLACK && self.left <= earlier.left + 5.0
        })
    }

    pub(super) fn stale_after(self, newer: Self) -> bool {
        self.start.zip(newer.start).is_some_and(|(old, start)| {
            self.at >= newer.at
                && seconds(newer.at, self.at) <= 7200
                && seconds(old, start) > SLACK
                && newer.resets_at.is_some_and(|r| r > self.at)
                && self.resets_at.is_some_and(|r| r > self.at)
        })
    }
}

pub(super) fn stale_vendor(id: &str) -> bool {
    matches!(
        id,
        "agy-cli" | "antigravity" | "antigravity-plugin" | "gemini"
    )
}

fn clean_glitches(points: &mut Vec<Point>) {
    let mut starts = vec![0];
    starts.extend(
        points
            .windows(2)
            .enumerate()
            .filter_map(|(i, pair)| pair[1].starts_cycle_after(pair[0]).then_some(i + 1)),
    );
    if starts.len() < 3 {
        return;
    }
    starts.push(points.len());
    let mut kept = Vec::with_capacity(points.len());
    let mut i = 0;
    while i + 1 < starts.len() {
        if let Some(&before) = kept.last() {
            let first = points[starts[i]];
            if first.starts_cycle_after(before)
                && let Some(returned) = (i + 1..starts.len() - 1)
                    .take_while(|&j| {
                        starts[j] - starts[i] <= MAX_GLITCH_POINTS
                            && seconds(first.at, points[starts[j] - 1].at) <= MAX_GLITCH_SECONDS
                    })
                    .find(|&j| points[starts[j]].same_fixed_cycle(before))
            {
                i = returned;
                continue;
            }
        }
        kept.extend_from_slice(&points[starts[i]..starts[i + 1]]);
        i += 1;
    }
    *points = kept;
}

fn add(points: &mut Vec<Point>, n: Point) -> bool {
    let Some(&last) = points.last() else {
        points.push(n);
        return true;
    };
    if n.at <= last.at {
        return false;
    }
    if n.starts_cycle_after(last) {
        let count = points.len();
        if let Some(first) = (count.saturating_sub(MAX_GLITCH_POINTS).max(1)..count)
            .rev()
            .take_while(|&i| seconds(points[i].at, last.at) <= MAX_GLITCH_SECONDS)
            .find(|&i| {
                points[i].starts_cycle_after(points[i - 1]) && n.same_fixed_cycle(points[i - 1])
            })
        {
            points.truncate(first);
        }
    }
    let replace = points.last().is_some_and(|&b| {
        !n.starts_cycle_after(b)
            && (seconds(b.at, n.at) < 30
                || points.iter().rev().nth(1).is_some_and(|&a| {
                    !b.starts_cycle_after(a)
                        && (seconds(a.at, n.at) < 300
                            || (n.left - b.left).abs() < 0.05
                                && (b.left - a.left).abs() < 0.05
                                && n.limit == b.limit
                                && b.limit == a.limit)
                }))
    });
    if replace {
        points.pop();
    }
    points.push(n);
    true
}

impl History {
    pub(super) fn normalize(&mut self, now: Timestamp) {
        for (key, lines) in &mut self.lines {
            let provider = key.split_once('|').map_or("", |(id, _)| id);
            for points in lines.values_mut() {
                points.sort_by_key(|p| p.at);
                clean_glitches(points);
                if stale_vendor(provider) {
                    let mut current = None;
                    points.retain(|p| {
                        if current.is_some_and(|last| p.stale_after(last)) {
                            return false;
                        }
                        current = Some(*p);
                        true
                    });
                }
            }
        }
        self.prune(now);
    }

    fn prune(&mut self, now: Timestamp) {
        let cutoff = now.checked_sub(RETENTION).unwrap_or(Timestamp::MIN);
        self.lines.retain(|_, lines| {
            lines.retain(|_, points| {
                let first = points.partition_point(|p| p.at < cutoff);
                points.drain(..first.max(points.len().saturating_sub(MAX_POINTS)));
                !points.is_empty()
            });
            !lines.is_empty()
        });
    }

    pub(super) fn latest(&self, card: &Card, window: &Window) -> Option<Point> {
        let key = format!("{}|{}", card.provider, user_key(&card.user));
        self.lines.get(&key)?.get(&window.line())?.last().copied()
    }

    pub(super) fn note(&mut self, card: &Card, now: Timestamp, stale: &[bool]) -> bool {
        let at = card.read_at.filter(|at| *at <= now).unwrap_or(now);
        let mut changed = false;
        for (i, win) in card.windows.iter().enumerate() {
            if stale[i] || !records_share(win) {
                continue;
            }
            let key = format!("{}|{}", card.provider, user_key(&card.user));
            let line = self
                .lines
                .entry(key)
                .or_default()
                .entry(win.line())
                .or_default();
            changed |= add(line, Point::of(win, at, now));
        }
        if changed {
            self.prune(now);
        }
        changed
    }

    pub(super) fn query(
        &self,
        since: Timestamp,
        provider: &str,
        user: &str,
        now: Timestamp,
    ) -> Vec<Value> {
        let user = user_key(user);
        let cutoff = now.checked_sub(RETENTION).unwrap_or(Timestamp::MIN);
        self.lines
            .iter()
            .filter_map(|(key, lines)| {
                let (p, u) = key.split_once('|')?;
                if !provider.is_empty() && p != provider || !user.is_empty() && user != u {
                    return None;
                }
                let lines: Vec<_> = lines
                    .iter()
                    .filter_map(|(name, points)| {
                        let first = points
                            .partition_point(|p| p.at < since)
                            .saturating_sub(1)
                            .max(points.partition_point(|p| p.at < cutoff));
                        (first < points.len())
                            .then(|| json!({"name":name,"points":&points[first..]}))
                    })
                    .collect();
                (!lines.is_empty()).then(|| json!({"provider":p,"user":u,"lines":lines}))
            })
            .collect()
    }
}

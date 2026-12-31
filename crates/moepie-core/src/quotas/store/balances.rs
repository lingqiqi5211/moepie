use super::{LocatedCard, RawMap};
use crate::{
    clock::Timestamp,
    quotas::{BalancePoint, BalanceTrend, Card, RETENTION, key::valid_amount, user_key},
};
use regex_lite::Regex;
use std::{
    collections::{BTreeMap, HashSet},
    sync::LazyLock,
    time::Duration,
};

const MAX_POINTS: usize = 4000;
const SHOW_DAYS: u64 = 14;
const FIT_DAYS: f64 = 7.;
const MAX_PREDICTION_DAYS: f64 = 365.;
static CURRENCY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([^\d-]+?)(-?\d[\d,]*(?:\.\d+)?)$").expect("wallet currency"));
static AMOUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-?\d[\d,]*(?:\.\d+)?").expect("wallet amount"));

#[derive(Clone, Default)]
pub(super) struct History {
    data: BTreeMap<String, Vec<BalancePoint>>,
    bad: RawMap,
}

impl History {
    pub(super) fn load(raw: RawMap) -> Self {
        let mut history = Self::default();
        for (name, raw) in raw {
            if let Ok(mut line) = serde_json::from_str::<Vec<BalancePoint>>(raw.get()) {
                line.retain(|p| p.at.is_some() && p.amount.is_finite());
                line.sort_by_key(|p| p.at);
                history.data.insert(name, line);
            } else {
                history.bad.insert(name, raw);
            }
        }
        history
    }

    pub(super) fn snapshot(&self) -> serde_json::Result<RawMap> {
        let mut result = self.bad.clone();
        for (name, data) in &self.data {
            result.insert(name.clone(), serde_json::value::to_raw_value(data)?);
        }
        Ok(result)
    }

    pub(super) fn note(&mut self, card: &Card, now: Timestamp) -> bool {
        if card.kind != "balance"
            || !card.balance_parts.is_empty()
            || !card.error.is_empty()
            || card.as_of.is_some()
        {
            return false;
        }
        let at = card.read_at.filter(|at| *at <= now).unwrap_or(now);
        let at = Timestamp::from_second(at.as_second()).expect("valid timestamp");
        let base = format!("{}|{}", card.provider, user_key(&card.user));
        let Some(amounts) = amounts(&card.balance) else {
            return false;
        };
        let many = amounts.len() > 1;
        let mut dirty = many && self.data.remove(&base).is_some();
        for (sign, amount) in amounts {
            let name = if many {
                format!("{base}|{}", sign.trim())
            } else {
                base.clone()
            };
            if self.bad.contains_key(&name) {
                continue;
            }
            let points = self.data.entry(name).or_default();
            dirty |= append(
                points,
                BalancePoint {
                    at: Some(at),
                    amount,
                },
            );
        }
        if dirty {
            let cutoff = now.checked_sub(RETENTION).unwrap_or(Timestamp::MIN);
            self.data.retain(|_, pts| {
                let first = pts.partition_point(|p| p.at < Some(cutoff));
                pts.drain(..first.max(pts.len().saturating_sub(MAX_POINTS)));
                !pts.is_empty()
            });
        }
        dirty
    }

    pub(super) fn trend(&self, card: &Card, now: Timestamp) -> Option<BalanceTrend> {
        if !card.balance_parts.is_empty() {
            return None;
        }
        let (key, currency) = series(card)?;
        let mut trend = trend(self.data.get(&key)?, now)?;
        trend.currency = currency;
        Some(trend)
    }

    pub(super) fn project(&self, rows: &mut [LocatedCard], now: Timestamp) {
        for row in rows.iter_mut() {
            if !row.card.balance.is_empty() {
                if let Some(trend) = self.trend(&row.card, now) {
                    row.card.balance_trend = Some(trend);
                }
                if row.card.kind == "balance" {
                    row.card.shared_balance.clear();
                }
            }
        }
    }

    pub(super) fn groups(&self, cards: &[&Card]) -> Vec<Option<usize>> {
        let mut grouped = vec![None; cards.len()];
        for (i, card) in cards.iter().enumerate() {
            if grouped[i].is_some() || !shareable(card) {
                continue;
            }
            for (j, other) in cards.iter().enumerate().skip(i + 1) {
                if grouped[j].is_none() && self.shared(card, other) {
                    grouped[i] = Some(i);
                    grouped[j] = Some(i);
                }
            }
        }
        grouped
    }

    fn shared(&self, a: &Card, b: &Card) -> bool {
        if a.provider != b.provider || a.balance != b.balance || !shareable(a) || !shareable(b) {
            return false;
        }
        let moved = |card| {
            let (line, _) = series(card)?;
            last_move(self.data.get(&line)?)
        };
        moved(a).zip(moved(b)).is_some_and(|((from, to), (a, b))| {
            a.amount == from.amount
                && b.amount == to.amount
                && b.at.zip(to.at).is_some_and(|(x, y)| {
                    x.duration_since(y).unsigned_abs() <= Duration::from_secs(300)
                })
        })
    }
}

fn shareable(card: &Card) -> bool {
    card.wide_balance
        && !card.user.is_empty()
        && !card.balance.is_empty()
        && card.error.is_empty()
        && card.as_of.is_none()
        && card.balance_parts.is_empty()
        && !card.balance.contains(" · ")
}

fn last_move(line: &[BalancePoint]) -> Option<(&BalancePoint, &BalancePoint)> {
    line.windows(2)
        .rev()
        .find(|w| w[0].amount != w[1].amount)
        .map(|w| (&w[0], &w[1]))
}

fn amounts(raw: &str) -> Option<Vec<(&str, f64)>> {
    if raw.contains(" · ") {
        let mut seen = HashSet::new();
        let multi = raw
            .split(" · ")
            .map(|p| {
                let capture = CURRENCY.captures(p.trim())?;
                let sign = capture.get(1)?.as_str();
                let n: f64 = capture.get(2)?.as_str().replace(',', "").parse().ok()?;
                (valid_amount(n) && !sign.trim().is_empty() && seen.insert(sign.trim()))
                    .then_some((sign, n))
            })
            .collect::<Option<Vec<_>>>();
        if multi.is_some() {
            return multi;
        }
    }
    single_amount(raw).map(|n| vec![("", n)])
}

fn single_amount(raw: &str) -> Option<f64> {
    if raw.contains('%') {
        return None;
    }
    let hit = AMOUNT.find(raw)?;
    let mut amount: f64 = hit.as_str().replace(',', "").parse().ok()?;
    match raw[hit.end()..].trim_start().chars().next() {
        Some('k' | 'K') => amount *= 1e3,
        Some('M') => amount *= 1e6,
        _ => {}
    }
    valid_amount(amount).then_some(amount)
}

fn series(card: &Card) -> Option<(String, String)> {
    let mut key = format!("{}|{}", card.provider, user_key(&card.user));
    let currencies = amounts(&card.balance)?;
    if currencies.len() > 1 {
        let sign = currencies.first()?.0;
        key.push('|');
        key.push_str(sign.trim());
        return Some((key, sign.to_owned()));
    }
    Some((key, String::new()))
}

fn append(points: &mut Vec<BalancePoint>, next: BalancePoint) -> bool {
    match points.as_mut_slice() {
        [.., last] if next.at <= last.at => return false,
        [.., first, last] => {
            let flat = next.amount == last.amount && last.amount == first.amount;
            let near = next
                .at
                .zip(first.at)
                .is_some_and(|(a, b)| a.as_second() - b.as_second() < 300);
            if flat || near && next.amount <= last.amount && last.amount <= first.amount {
                *last = next;
                return true;
            }
        }
        _ => {}
    }
    points.push(next);
    true
}

fn trend(pts: &[BalancePoint], now: Timestamp) -> Option<BalanceTrend> {
    let cutoff = now.checked_sub(Duration::from_secs(SHOW_DAYS * 86400)).ok();
    let shown = &pts[pts.partition_point(|p| p.at < cutoff)..];
    if shown.len() < 2 {
        return None;
    }
    let mut trend = BalanceTrend {
        points: shown.to_vec(),
        ..Default::default()
    };
    let mut i = shown.len() - 1;
    while i > 0
        && shown[i - 1].amount >= shown[i].amount
        && shown[i - 1].at.is_some_and(|at| days(now, at) <= FIT_DAYS)
    {
        i -= 1;
    }
    let fit = &shown[i..];
    let (first, last) = fit.first()?.at.zip(fit.last()?.at)?;
    if fit.len() < 3 || last.as_second() - first.as_second() < 3600 {
        return Some(trend);
    }
    let Some((slope, intercept)) = fit_line(fit, first) else {
        return Some(trend);
    };
    let fit_now = intercept + slope * days(now, first);
    if !valid_amount(fit_now) {
        return Some(trend);
    }
    let round = |n: f64| {
        if n.abs() >= (1u64 << 53) as f64 {
            n
        } else {
            (n * 1e4).round() / 1e4
        }
    };
    trend.fit_from = Some(first);
    trend.fit_start = round(intercept);
    trend.fit_now = round(fit_now);
    trend.per_day = round(-slope);
    let until = -intercept / slope;
    if slope < 0. && until <= FIT_DAYS + MAX_PREDICTION_DAYS {
        let out = if fit_now <= 0. {
            Some(now)
        } else {
            // A clock rollback can put the entire fit in the future. Its zero
            // crossing may precede the first point, yet still be after now.
            Duration::try_from_secs_f64(until.abs() * 86400.)
                .ok()
                .and_then(|delta| {
                    if until < 0. {
                        first.checked_sub(delta).ok()
                    } else {
                        first.checked_add(delta).ok()
                    }
                })
                .map(|out| out.max(now))
        };
        trend.runs_out = out
            .filter(|out| days(*out, now) <= MAX_PREDICTION_DAYS)
            .and_then(|out| Timestamp::from_second(out.as_second()).ok());
    }
    Some(trend)
}

fn fit_line(fit: &[BalancePoint], first: Timestamp) -> Option<(f64, f64)> {
    let (mut sx, mut sy, mut sxx, mut sxy) = (0., 0., 0., 0.);
    for point in fit {
        let x = days(point.at?, first);
        sx += x;
        sy += point.amount;
        sxx += x * x;
        sxy += x * point.amount;
    }
    let n = fit.len() as f64;
    let den = n * sxx - sx * sx;
    if den <= 0. {
        return None;
    }
    let slope = (n * sxy - sx * sy) / den;
    let intercept = (sy - slope * sx) / n;
    (valid_amount(slope) && valid_amount(intercept)).then_some((slope, intercept))
}

fn days(at: Timestamp, from: Timestamp) -> f64 {
    (at.as_second() - from.as_second()) as f64 / 86400.
}

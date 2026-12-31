use std::{borrow::Cow, time::Duration};

use super::Call;
use crate::{
    clock::{TimeZone, Timestamp},
    quotas::{Card, Point, Window, WindowSpend},
};

pub(super) const HOLDS_FLOOR: f64 = 5.0;

const MIN_READINGS: usize = 5;
const MIN_STRETCHES: usize = 3;
const MIN_FALL: f64 = 10.0;
const MAX_OUTSIDE: f64 = 0.2;
const MIN_R2: f64 = 0.85;
const HIGH_R2: f64 = 0.95;
const MAX_DRIFT: f64 = 0.3;
const SHORT: Duration = Duration::from_secs(5 * 3600);
const IDLE_GAP: Duration = Duration::from_secs(24 * 3600);
const REGIME_RATIO: f64 = 3.0;

pub(super) fn live_point(point: &Point) -> bool {
    point.resets_at.is_none_or(|reset| reset > point.at)
}

pub(super) fn current_point(window: &Window, at: Timestamp) -> Point {
    let resets_at = window.absolute_reset(at);
    Point {
        at,
        left: (100.0 - window.used).max(0.0),
        start: None,
        resets_at,
        limit: if resets_at.is_none() && window.limit.is_finite() {
            window.limit.max(0.0)
        } else {
            0.0
        },
    }
}

// Pass ascending history with expired samples removed. Append the current
// point to the returned slice when it has no sample at `at`.
pub(super) fn cycle<'a>(points: &'a [Point], window: &Window, at: Timestamp) -> &'a [Point] {
    let points = &points[..points.partition_point(|point| point.at <= at)];
    if let Some(&last) = points.last()
        && last.at < at
        && starts_cycle(last, current_point(window, at))
    {
        return &points[points.len()..];
    }
    let start = points
        .windows(2)
        .rposition(|pair| starts_cycle(pair[0], pair[1]))
        .map_or(0, |index| index + 1);
    &points[start..]
}

fn starts_cycle(before: Point, after: Point) -> bool {
    after.starts_cycle_after(before) && !top_up(before, after)
}

fn top_up(before: Point, after: Point) -> bool {
    before.resets_at.is_none()
        && after.resets_at.is_none()
        && before.limit > 0.0
        && after.limit > 0.0
}

pub(super) fn candidate(
    card: &Card,
    window: &Window,
    at: Timestamp,
    first: Option<Timestamp>,
) -> bool {
    let unit = window.unit.trim();
    let token_limit = window.limit > 0.0
        && (unit.eq_ignore_ascii_case("token") || unit.eq_ignore_ascii_case("tokens"));
    if !card.error.is_empty()
        || !card.from.is_empty()
        || !card.balance.is_empty()
        || token_limit
        || window.unlimited
        || window.text
        || window.aside
        || !window.family.is_empty()
        || !window.pool.is_empty()
        || window.balance.is_some()
        || window.not_read_since.is_some()
        || window.used.is_nan()
        || window.resets_at.is_some_and(|end| end <= at)
    {
        return false;
    }
    if card.user.is_empty() {
        return true;
    }
    if window.used < HOLDS_FLOOR {
        return false;
    }

    let span = window.named_span();
    let Some(end) = window.absolute_reset(at) else {
        return true;
    };
    if span.is_zero() {
        return true;
    }
    window_start(end, span)
        .is_some_and(|start| start < at && first.is_none_or(|first| first > start))
}

pub(super) fn window_start(end: Timestamp, span: Duration) -> Option<Timestamp> {
    if span != Duration::from_secs(30 * 86400) {
        return end.checked_sub(span).ok();
    }

    // Preserve Go's date overflow when the previous month is shorter.
    let end = TimeZone::UTC.to_datetime(end);
    let month = end.with().day(1).build().ok()?;
    let month = month.checked_sub(jiff::Span::new().months(1)).ok()?;
    let start = month
        .checked_add(jiff::Span::new().days(i64::from(end.day()) - 1))
        .ok()?;
    TimeZone::UTC.to_timestamp(start).ok()
}

pub(super) fn short(window: &Window) -> bool {
    let span = window.named_span();
    !span.is_zero() && span <= SHORT
}

// Express each reading as a percentage of the latest known whole.
pub(super) fn in_amounts(points: &[Point]) -> Cow<'_, [Point]> {
    let Some(last) = points.last().filter(|point| point.limit > 0.0) else {
        return Cow::Borrowed(points);
    };
    let mut normalized = points.to_vec();
    let mut whole = last.limit;
    for point in normalized.iter_mut().rev() {
        if point.limit > 0.0 {
            whole = point.limit;
        }
        point.left = point.left * whole / last.limit;
    }
    Cow::Owned(normalized)
}

pub(super) struct Stretch<'a> {
    pub(super) from: Timestamp,
    pub(super) to: Timestamp,
    pub(super) fell: f64,
    pub(super) calls: &'a [Call],
}

impl Stretch<'_> {
    pub(super) fn duration(&self) -> Duration {
        self.to.duration_since(self.from).unsigned_abs()
    }
}

pub(super) fn stretches<'a>(
    points: &'a [Point],
    mut calls: &'a [Call],
) -> impl Iterator<Item = Stretch<'a>> + 'a {
    points.windows(2).map(move |pair| {
        let from = pair[0].at;
        let to = pair[1].at;
        calls = &calls[calls.partition_point(|call| call.at <= from)..];
        let (inside, rest) = calls.split_at(calls.partition_point(|call| call.at <= to));
        calls = rest;
        Stretch {
            from,
            to,
            fell: pair[0].left - pair[1].left,
            calls: inside,
        }
    })
}

pub(super) fn price(call: &Call) -> Option<f64> {
    call.cost.filter(|cost| cost.is_finite())
}

fn check_readings(points: &[Point]) -> Result<(), &'static str> {
    if points.len() < MIN_READINGS {
        return Err("few");
    }
    let moved: f64 = points
        .windows(2)
        .map(|pair| (pair[0].left - pair[1].left).max(0.0))
        .sum();
    if moved < MIN_FALL {
        return Err("still");
    }
    Ok(())
}

pub(super) fn estimate(
    points: &[Point],
    calls: &[Call],
    first: Option<Timestamp>,
) -> Result<WindowSpend, &'static str> {
    let points = in_amounts(points);
    check_readings(&points)?;
    let first = first.ok_or("none")?;
    let points = &points[points.partition_point(|point| point.at < first)..];

    match fit(points, calls) {
        Err(why) if why != "none" => {
            for index in breaks(points, calls) {
                if let Ok(result) = fit(&points[index..], calls) {
                    return Ok(result);
                }
            }
            Err(why)
        }
        result => result,
    }
}

#[derive(Clone, Copy, Default)]
struct Spend {
    cost: f64,
    tokens: i128,
    calls: i64,
}

impl Spend {
    fn add(&mut self, cost: f64, tokens: i64) {
        self.cost += cost;
        self.tokens += i128::from(tokens);
        self.calls += 1;
    }
}

fn changed_rate(previous: Spend, current: Spend) -> bool {
    if previous.tokens <= 0 || previous.cost <= 0.0 || current.tokens <= 0 || current.cost <= 0.0 {
        return false;
    }
    let ratio = (current.cost / current.tokens as f64) / (previous.cost / previous.tokens as f64);
    !ratio.is_nan() && !(1.0 / REGIME_RATIO..=REGIME_RATIO).contains(&ratio)
}

fn breaks(points: &[Point], calls: &[Call]) -> Vec<usize> {
    let mut breaks = Vec::new();
    let mut previous = Spend::default();
    for (index, stretch) in stretches(points, calls).enumerate() {
        let mut current = Spend::default();
        for call in stretch.calls {
            if let Some(cost) = price(call) {
                current.add(cost, call.tokens);
            }
        }
        if changed_rate(previous, current) {
            if breaks.last() != Some(&index) {
                breaks.push(index);
            }
            previous = Spend::default();
        }
        previous.cost += current.cost;
        previous.tokens += current.tokens;
        if stretch.duration() > IDLE_GAP && stretch.fell <= 0.0 {
            breaks.push(index + 1);
            previous = Spend::default();
        }
    }
    breaks
}

#[derive(Default)]
struct Observations {
    spent: Spend,
    used: f64,
    outside: f64,
    samples: Vec<(f64, f64)>,
}

fn observations(points: &[Point], calls: &[Call]) -> Result<Observations, &'static str> {
    let mut observed = Observations::default();
    let mut carry = Spend::default();
    let mut any = false;
    for (index, stretch) in stretches(points, calls).enumerate() {
        let mut batch = carry;
        for call in stretch.calls {
            batch.add(price(call).ok_or("unpriced")?, call.tokens);
            any = true;
        }

        let fell = stretch.fell;
        if fell < 0.0 && top_up(points[index], points[index + 1]) {
            carry = Spend::default();
        } else if fell > 0.0 && batch.cost > 0.0 {
            observed.spent.cost += batch.cost;
            observed.spent.tokens += batch.tokens;
            observed.spent.calls += batch.calls;
            observed.used += fell;
            observed.samples.push((observed.spent.cost, observed.used));
            carry = Spend::default();
        } else if fell > 0.0 {
            observed.outside += fell;
        } else if batch.cost > 0.0 {
            carry = batch;
        }
    }
    if any { Ok(observed) } else { Err("none") }
}

fn regression(samples: &[(f64, f64)]) -> (f64, f64) {
    let (xy, xx, y) = samples.iter().fold((0.0, 0.0, 0.0), |sum, &(x, y)| {
        (sum.0 + x * y, sum.1 + x * x, sum.2 + y)
    });
    let slope = xy / xx;
    let mean = y / samples.len() as f64;
    let (residual, total) = samples.iter().fold((0.0, 0.0), |sum, &(x, y)| {
        let error = y - slope * x;
        let centered = y - mean;
        (sum.0 + error * error, sum.1 + centered * centered)
    });
    let r2 = if total > 0.0 {
        1.0 - residual / total
    } else {
        1.0
    };
    (slope, r2)
}

fn fit(points: &[Point], calls: &[Call]) -> Result<WindowSpend, &'static str> {
    check_readings(points)?;
    let obs = observations(points, calls)?;
    let moved = obs.used + obs.outside;
    if moved < MIN_FALL {
        return Err("still");
    }
    if obs.outside > MAX_OUTSIDE * moved {
        return Err("outside");
    }
    if obs.samples.len() < MIN_STRETCHES {
        return Err("few");
    }

    let whole = 100.0 * obs.spent.cost / obs.used;
    let (slope, r2) = regression(&obs.samples);
    if !whole.is_finite()
        || !slope.is_finite()
        || !r2.is_finite()
        || slope <= 0.0
        || r2 < MIN_R2
        || (100.0 / slope - whole).abs() > MAX_DRIFT * whole
    {
        return Err("unsteady");
    }

    let sure = if points[points.len() - 1].left <= 0.0 && obs.outside == 0.0 {
        "measured"
    } else if r2 >= HIGH_R2 && obs.used >= MIN_FALL {
        "high"
    } else {
        "medium"
    };
    let per_m = if obs.spent.tokens > 0 {
        obs.spent.cost / obs.spent.tokens as f64 * 1e6
    } else {
        0.0
    };
    Ok(WindowSpend {
        cost: whole,
        per_m,
        used: obs.used,
        outside: obs.outside,
        readings: points.len() as i64,
        calls: obs.spent.calls,
        r2: (r2 * 1000.0).round() / 1000.0,
        sure: sure.into(),
        since: Some(points[0].at),
    })
}

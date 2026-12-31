//! Scale only the fraction of a window attributable to this machine. Actual
//! routed counts survive every refusal, including a late start of the log.
use super::{Call, Lines, models, outside, period, spend};
use crate::{
    clock::Timestamp,
    quotas::{Card, Point, Window, WindowHolds, WindowRouted},
};

pub(super) struct Account<'a> {
    pub(super) lines: &'a Lines,
    pub(super) first: Option<Timestamp>,
    pub(super) calls: &'a [Call],
    pub(super) sole: bool,
    pub(super) historical: bool,
}

struct Sample<'a> {
    start: Timestamp,
    used: f64,
    calls: &'a [Call],
    points: &'a [Point],
}

impl Sample<'_> {
    fn routed(&self) -> Option<WindowRouted> {
        let mut sum = WindowRouted {
            since: Some(self.start),
            ..Default::default()
        };
        let mut priced = true;
        for c in self.calls {
            sum.calls += 1;
            sum.direct_calls += i64::from(c.direct);
            sum.tokens = sum.tokens.saturating_add(c.tokens);
            sum.cache_read = sum.cache_read.saturating_add(c.cache_read);
            sum.cache_write = sum.cache_write.saturating_add(c.cache_write);
            if let Some(cost) = spend::price(c) {
                sum.cost += cost;
            } else {
                priced = false;
            }
        }
        if !sum.cost.is_finite() {
            sum.cost = 0.;
        }
        sum.priced = priced && sum.cost > 0.;
        (sum.calls > 0).then_some(sum)
    }

    fn scale(&self, routed: WindowRouted, delta: bool) -> Result<WindowHolds, &'static str> {
        let (outside, low) =
            outside::deduction(self.points, self.calls, self.used).ok_or("outside")?;
        let scale = 100. / (self.used - outside);
        let tokens = (routed.tokens as f64 * scale).round() as i64;
        let cost = if routed.priced {
            routed.cost * scale
        } else {
            0.
        };
        if !scale.is_finite() || !cost.is_finite() {
            return Err("outside");
        }
        Ok(WindowHolds {
            tokens,
            cost,
            priced: routed.priced,
            used: self.used,
            delta,
            routed,
            since: Some(self.start),
            outside,
            low,
        })
    }
}

impl Account<'_> {
    pub(super) fn fill(&self, card: &mut Card, now: Timestamp) {
        if !card.error.is_empty()
            || !card.from.is_empty()
            || !card.balance.is_empty()
            || card.user.is_empty() && !self.sole
        {
            return;
        }
        let at = period::read_at(card, now);
        // In a historical report each line has its own reading time, but a
        // later reading on a sibling line can explain a paid call in this period.
        let dry_through = if self.historical { now } else { at };
        let dry = period::dry_runs(card, self.lines, at, dry_through);
        let mut windows = card.windows.clone();
        for w in &mut windows {
            if w.unlimited
                || !w.family.is_empty()
                || w.aside && w.pool.is_empty()
                || !w.used.is_finite()
                || w.not_read_since.is_some()
                || !models::known(&card.windows, w)
            {
                continue;
            }
            let points = self
                .lines
                .get(&w.line())
                .map(Vec::as_slice)
                .unwrap_or_default();
            let calls: Vec<_> = self
                .calls
                .iter()
                .take_while(|c| c.at <= at)
                .filter(|c| models::counts(&card.windows, w, &c.model))
                .cloned()
                .collect();
            let mut line = Line {
                points,
                at,
                calls: &calls,
                dry: &dry,
                account: self,
            };
            if !card.user.is_empty() {
                w.holds = None;
                w.routed = None;
                w.holds_why = match line.holds(w, &card.windows) {
                    Ok(holds) => {
                        w.holds = Some(holds);
                        String::new()
                    }
                    Err(why) => why.to_string(),
                };
            }
            if !self.historical && w.holds.is_none() && spend::candidate(card, w, at, self.first) {
                line.fit(w);
            }
        }
        card.windows = windows;
    }
}

struct Line<'a> {
    points: &'a [Point],
    at: Timestamp,
    calls: &'a [Call],
    dry: &'a [period::Dry],
    account: &'a Account<'a>,
}

impl Line<'_> {
    fn holds(&mut self, w: &mut Window, ws: &[Window]) -> Result<WindowHolds, &'static str> {
        let low = w.used < spend::HOLDS_FLOOR;
        let start =
            period::bounds(w, self.at, self.points).map_err(|why| if low { "low" } else { why })?;
        let calls = &self.calls[self.calls.partition_point(|c| c.at < start)..];
        let points = period::full_points(self.points, w, start, self.at);
        let span = Sample {
            start,
            used: w.used,
            calls,
            points: &points,
        };
        w.routed = span.routed();
        if low {
            return Err("low");
        }
        if self.account.first.is_none_or(|first| first > start) {
            if self.account.historical {
                return Err("log");
            }
            return self.delta(w, start);
        }
        let routed = w.routed.clone().ok_or("none")?;
        if self
            .dry
            .iter()
            .any(|run| run.paid_elsewhere(ws, self.account.calls, calls))
        {
            return Err("credits");
        }
        span.scale(routed, false)
    }

    fn delta(&self, w: &Window, start: Timestamp) -> Result<WindowHolds, &'static str> {
        let floor = start.max(self.account.first.ok_or("log")?);
        let points = period::cycle(self.points, w, self.at);
        let points = &points[points.partition_point(|p| p.at < floor)..];
        let from = points.first().ok_or("log")?;
        let to = points.last().ok_or("log")?;
        let used = from.left - to.left;
        if from.at >= to.at
            || used < spend::HOLDS_FLOOR
            || self.dry.iter().any(|d| d.overlaps(from.at, to.at))
        {
            return Err("log");
        }
        let calls = &self.calls[self.calls.partition_point(|c| c.at <= from.at)
            ..self.calls.partition_point(|c| c.at <= to.at)];
        let span = Sample {
            start: from.at,
            used,
            calls,
            points,
        };
        span.scale(span.routed().ok_or("log")?, true)
    }

    fn fit(&self, w: &mut Window) {
        let result = if w.holds_why == "outside" {
            Err("outside")
        } else if spend::short(w) {
            Err("short")
        } else {
            let points = period::cycle(self.points, w, self.at);
            spend::estimate(&points, self.calls, self.account.first)
        };
        match result {
            Ok(s) => {
                w.spend = Some(s);
                w.spend_why.clear();
            }
            Err(why) => {
                w.spend = None;
                w.spend_why = why.to_string();
            }
        }
    }
}

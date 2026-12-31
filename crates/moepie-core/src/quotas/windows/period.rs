//! A reading belongs to one quota line. Dates, the last refill and exhausted
//! periods have to be resolved before any of that line's calls can be scaled.
use super::{Call, Lines, spend};
use crate::{
    clock::Timestamp,
    quotas::{Card, Point, Window},
};

pub(super) fn read_at(card: &Card, now: Timestamp) -> Timestamp {
    card.read_at.filter(|at| *at <= now).unwrap_or(now)
}

pub(super) fn bounds(
    w: &Window,
    at: Timestamp,
    history: &[Point],
) -> Result<Timestamp, &'static str> {
    let end = w.absolute_reset(at).ok_or("clock")?;
    let span = w.named_span();
    if span.is_zero() {
        return Err("span");
    }
    let start = spend::window_start(end, span).ok_or("span")?;
    if start >= at || at >= end {
        return Err("");
    }
    if w.used < spend::HOLDS_FLOOR {
        return Ok(start);
    }
    let points = &history[..history.partition_point(|p| p.at <= at)];
    let observed = points
        .windows(2)
        .rev()
        .find(|p| p[1].starts_cycle_after(p[0]))
        .map(|p| refill(p[0], p[1]));
    Ok(observed.filter(|t| start < *t && *t < at).unwrap_or(start))
}

fn refill(prev: Point, p: Point) -> Timestamp {
    let observed = p.start.unwrap_or(p.at);
    if let Some(reset) = prev.resets_at.filter(|t| *t <= p.at) {
        return observed.max(reset);
    }
    if prev.at < observed && observed <= p.at {
        return observed;
    }
    // An idle allowance can lose its first calls before the next poll.
    if prev.resets_at.is_none() && prev.left >= 99.95 && p.left < 99.95 {
        prev.at
    } else {
        p.at
    }
}

pub(super) fn cycle(history: &[Point], w: &Window, at: Timestamp) -> Vec<Point> {
    let mut points: Vec<_> = history
        .iter()
        .copied()
        .take_while(|p| p.at <= at)
        .filter(spend::live_point)
        .collect();
    let cut = points.len() - spend::cycle(&points, w, at).len();
    points.drain(..cut);
    if points.last().is_none_or(|p| p.at < at) {
        points.push(spend::current_point(w, at));
    }
    points
}

pub(super) fn full_points(
    history: &[Point],
    w: &Window,
    start: Timestamp,
    at: Timestamp,
) -> Vec<Point> {
    if history.is_empty() {
        return Vec::new();
    }
    let samples = cycle(history, w, at);
    let mut points = spend::in_amounts(&samples).into_owned();
    let cut = points.partition_point(|p| p.at < start);
    if cut == 0
        && let Some(p) = points.first().filter(|p| p.at > start)
    {
        points.insert(
            0,
            Point {
                at: start,
                left: 100.,
                resets_at: p.resets_at,
                start: None,
                limit: 0.,
            },
        );
    } else {
        points.drain(..cut);
    }
    points
}

pub(super) struct Dry {
    line: String,
    last_left: Option<Timestamp>,
    first_dry: Timestamp,
    refilled: Option<Timestamp>,
}

impl Dry {
    pub(super) fn overlaps(&self, start: Timestamp, end: Timestamp) -> bool {
        self.last_left.is_none_or(|at| at <= end) && self.refilled.is_none_or(|at| at > start)
    }

    // A successful reply after the first dry reading makes every counted
    // call since the last positive reading suspect, but only for this pool.
    pub(super) fn paid_elsewhere(
        &self,
        ws: &[Window],
        account: &[Call],
        included: &[Call],
    ) -> bool {
        let line = ws
            .iter()
            .find(|w| w.family.is_empty() && w.line() == self.line);
        let in_run = |c: &Call| {
            self.overlaps(c.at, c.at) && line.is_none_or(|w| super::models::counts(ws, w, &c.model))
        };
        included.iter().any(in_run)
            && (self.last_left.is_none()
                || account
                    .iter()
                    .any(|c| c.at >= self.first_dry && c.success && in_run(c)))
    }
}

pub(super) fn dry_runs(card: &Card, lines: &Lines, at: Timestamp, through: Timestamp) -> Vec<Dry> {
    let mut runs = Vec::new();
    for (name, points) in lines {
        let points = &points[..points.partition_point(|p| p.at <= through)];
        let current = card
            .windows
            .iter()
            .find(|w| w.line() == *name)
            .filter(|w| usable(w))
            .filter(|_| points.last().is_none_or(|p| p.at < at))
            .map(|w| spend::current_point(w, at));
        find_runs(name, points.iter().copied().chain(current), &mut runs);
    }
    for w in card
        .windows
        .iter()
        .filter(|w| usable(w) && !lines.contains_key(&w.line()))
    {
        find_runs(
            &w.line(),
            std::iter::once(spend::current_point(w, at)),
            &mut runs,
        );
    }
    runs
}

fn usable(w: &Window) -> bool {
    !w.unlimited
        && !w.aside
        && w.family.is_empty()
        && w.used.is_finite()
        && w.not_read_since.is_none()
}

fn find_runs(line: &str, points: impl Iterator<Item = Point>, out: &mut Vec<Dry>) {
    let mut last_left = None;
    let mut open: Option<Dry> = None;
    for p in points {
        if let Some(run) = open.take_if(|d| d.refilled.is_some_and(|end| end <= p.at)) {
            last_left = run.refilled;
            out.push(run);
        }
        if p.left > 0. {
            if let Some(mut run) = open.take() {
                run.refilled = Some(p.at);
                out.push(run);
            }
            last_left = Some(p.at);
        } else if spend::live_point(&p) {
            let run = open.get_or_insert_with(|| Dry {
                line: line.to_string(),
                last_left,
                first_dry: p.at,
                refilled: None,
            });
            if p.resets_at.is_some() {
                run.refilled = p.resets_at;
            }
        }
    }
    out.extend(open);
}

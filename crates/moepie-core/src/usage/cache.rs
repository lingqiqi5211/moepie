//! Retain a few complete aggregate results per handle. Partial pages never
//! participate. Merge only new rowids, including backdated appends from peers.
use super::{
    Dimension, Error, Filter, Page, Point, Report, Totals, Unit, UsageView, aggregate, period,
    query::Selection,
};
use rusqlite::Connection;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, PoisonError},
};

const ENTRIES: usize = 8;
const GROUPS: usize = 128;
const DELTA: i64 = 8192;

#[derive(Default)]
pub(super) struct Cache(Mutex<VecDeque<Entry>>, Mutex<Option<Series>>);

struct Series {
    revision: i64,
    view: UsageView,
    filter: Filter,
    zone: jiff::tz::TimeZone,
    unit: Unit,
    high: i64,
    points: Vec<Point>,
}

impl Selection {
    pub(super) fn after(&mut self, after: i64) {
        self.sql.push_str(" AND id>?");
        self.args.push(after.into());
        self.tail = true;
    }
}

fn same(a: &UsageView, b: &UsageView) -> bool {
    Arc::ptr_eq(&a.prices, &b.prices) && Arc::ptr_eq(&a.names, &b.names)
}
struct Entry {
    revision: i64,
    filter: Filter,
    by: Option<Dimension>,
    high: i64,
    view: UsageView,
    report: Report,
}

impl Entry {
    fn matches(&self, view: &UsageView, f: &Filter, by: Option<Dimension>) -> bool {
        self.filter == *f && (by.is_none() || self.by == by) && same(&self.view, view)
    }
}

pub(super) struct ReadView<'a> {
    pub db: &'a Connection,
    pub view: &'a UsageView,
}

impl Cache {
    pub fn read(
        &self,
        snapshot: ReadView<'_>,
        f: &Filter,
        by: Option<Dimension>,
        page: &Page,
    ) -> Result<Report, Error> {
        let ReadView { db, view } = snapshot;
        page.decode::<()>()?;
        let revision: i64 = db.query_row("SELECT clear_revision()", [], |r| r.get(0))?;
        let limit = usize::from(page.limit);
        let high: i64 = db.query_row("SELECT coalesce(max(id),0) FROM calls", [], |r| r.get(0))?;
        let cached = {
            let entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            entries
                .iter()
                .rev()
                .find(|e| {
                    e.revision == revision
                        && e.matches(view, f, by)
                        && (0..=DELTA).contains(&(high - e.high))
                        && (by.is_none() || e.report.groups.len() <= limit)
                })
                .map(|e| (e.high, e.report.clone()))
        };
        let read = |after: Option<i64>| {
            let mut s = Selection::new(f)?;
            if let Some(after) = after {
                s.after(after);
            }
            if let Some(by) = by {
                return aggregate::groups(db, s, by, page, Some(high));
            }
            s.snapshot(db, Some(high))?;
            Ok(Report {
                totals: aggregate::totals(db, &s)?,
                groups: Vec::new(),
                next_cursor: None,
            })
        };
        let report = if let Some((after, mut previous)) = cached {
            if by.is_none() {
                previous.groups.clear();
            }
            if high == after {
                return Ok(previous);
            }
            let delta = read(Some(after))?;
            if delta.next_cursor.is_none()
                && previous.merge(delta)
                && previous.groups.len() <= limit
            {
                previous
            } else {
                read(None)?
            }
        } else {
            read(None)?
        };
        if report.next_cursor.is_none() && report.groups.len() <= GROUPS {
            let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            entries.retain(|e| e.by != by || e.filter != *f);
            if entries.len() >= ENTRIES {
                entries.pop_front();
            }
            entries.push_back(Entry {
                revision,
                filter: f.clone(),
                by,
                high,
                view: view.clone(),
                report: report.clone(),
            });
        }
        Ok(report)
    }

    pub fn series(
        &self,
        snapshot: ReadView<'_>,
        f: &Filter,
        unit: Unit,
        zone: &jiff::tz::TimeZone,
    ) -> Result<Vec<Point>, Error> {
        let ReadView { db, view } = snapshot;
        let high: i64 = db.query_row("SELECT coalesce(max(id),0) FROM calls", [], |r| r.get(0))?;
        let revision: i64 = db.query_row("SELECT clear_revision()", [], |r| r.get(0))?;
        let cached = self
            .1
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|s| {
                s.revision == revision
                    && same(view, &s.view)
                    && s.filter == *f
                    && s.zone == *zone
                    && s.unit == unit
                    && (0..=DELTA).contains(&(high - s.high))
            })
            .map(|s| (s.high, s.points.clone()));
        let points = if let Some((id, mut old)) = cached {
            if high == id {
                return Ok(old);
            }
            let delta = period::series(db, f, unit, zone, Some(id))?;
            if old.len() == delta.len()
                && old
                    .iter_mut()
                    .zip(delta)
                    .all(|(p, d)| p.start == d.start && p.totals.merge(d.totals))
            {
                old
            } else {
                period::series(db, f, unit, zone, None)?
            }
        } else {
            period::series(db, f, unit, zone, None)?
        };
        if points.len() <= 744 {
            *self.1.lock().unwrap_or_else(PoisonError::into_inner) = Some(Series {
                view: view.clone(),
                filter: f.clone(),
                revision,
                zone: zone.clone(),
                unit,
                high,
                points: points.clone(),
            });
        }
        Ok(points)
    }
}

impl Report {
    fn merge(&mut self, delta: Self) -> bool {
        if !self.totals.merge(delta.totals) {
            return false;
        }
        for group in delta.groups {
            let at = self.groups.binary_search_by(|a| {
                (&a.value, &a.provider, &a.session_agent).cmp(&(
                    &group.value,
                    &group.provider,
                    &group.session_agent,
                ))
            });
            match at {
                Ok(i) => {
                    if !self.groups[i].totals.merge(group.totals) {
                        return false;
                    }
                }
                Err(i) => self.groups.insert(i, group),
            }
        }
        true
    }
}

impl Totals {
    // Overflow or a non-finite sum falls back to the same full SQL fold as
    // an uncached read. Keep absence distinct from an explicit zero.
    fn merge(&mut self, other: Self) -> bool {
        macro_rules! counts {
            ($($field:ident),*)=>{$(
                let Some(sum)=self.$field.checked_add(other.$field) else {return false};
                self.$field=sum;
            )*};
        }
        counts!(
            requests,
            errors,
            retried,
            loops,
            input,
            output,
            reasoning,
            cache_read,
            cache_write,
            cache_write_1h,
            cache_unknown,
            cache_unknown_calls,
            timed,
            ttft_ms,
            decode_n,
            decode_ms,
            decode_out,
            credited,
            unpriced,
            up_bytes,
            down_bytes,
            image_files_saved,
            up_calls,
            up_measured,
            up_system,
            up_tools,
            up_images
        );
        for (sum, extra) in [
            (&mut self.credits, other.credits),
            (&mut self.cost_usd, other.cost_usd),
        ] {
            if let Some(x) = extra {
                let next = sum.unwrap_or_default() + x;
                if !next.is_finite() {
                    return false;
                }
                *sum = Some(next);
            }
        }
        self.cache_saved_usd += other.cache_saved_usd;
        self.cache_saved_usd.is_finite()
    }
}

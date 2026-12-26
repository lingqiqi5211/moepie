use super::{
    Query, Time,
    page::{DIMENSIONS, Shares},
    sum::Sum,
};
use moepie_core::{
    clock::{TimeZone, Timestamp},
    usage::{Error, Record},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Default)]
struct Point {
    sum: Sum,
    by: Shares,
}
#[derive(Default)]
pub(super) struct Chart {
    cells: BTreeMap<i64, Point>,
    totals: Shares,
    first: Option<Timestamp>,
}
const DAY: i64 = 86400;
fn invalid<T>(_: T) -> Error {
    Error::Invalid("usage calendar")
}
// Number dates on the civil calendar, independent of UTC offset transitions.
fn day(at: Timestamp, t: Time<'_>) -> Result<i64, Error> {
    let date = t.zone.to_datetime(at).date();
    Ok(TimeZone::UTC
        .to_timestamp(date.at(0, 0, 0, 0))
        .map_err(invalid)?
        .as_second()
        / DAY)
}
fn hourly(q: &Query<'_>, t: Time<'_>) -> bool {
    let Some(from) = q.filter.from else {
        return false;
    };
    if q.period.starts_with("last:") {
        return t.now.duration_since(from).as_nanos() <= 48 * 3600 * 1_000_000_000i128;
    }
    q.period == "today" || q.period.split_once("..").is_some_and(|(a, b)| a == b)
}
fn stamp(n: i64, t: Time<'_>, start: Timestamp) -> Result<Timestamp, Error> {
    let date = TimeZone::UTC
        .to_datetime(Timestamp::from_second(n * DAY).map_err(invalid)?)
        .date();
    t.zone
        .to_timestamp(date.to_datetime(t.zone.to_datetime(start).time()))
        .map_err(invalid)
}
impl Chart {
    pub fn add(
        &mut self,
        at: Timestamp,
        ids: [&str; 5],
        sum: &Sum,
        ctx: (&Query<'_>, Time<'_>),
    ) -> Result<(), Error> {
        let (q, t) = ctx;
        self.first = Some(self.first.map_or(at, |prev| prev.min(at)));
        let index = if hourly(q, t) {
            at.duration_since(q.filter.from.unwrap()).as_secs() / 3600
        } else {
            day(at, t)?
        };
        let point = self.cells.entry(index).or_default();
        point.sum.merge(sum);
        if !q.summary {
            for (dim, id) in DIMENSIONS.into_iter().zip(ids) {
                self.totals.add(dim, id, sum);
                point.by.add(dim, id, sum);
            }
        }
        Ok(())
    }
    pub fn render(mut self, q: &Query<'_>, t: Time<'_>, out: &mut Value) -> Result<(), Error> {
        let rolling = q.period.starts_with("last:");
        let from = if let Some(at) = q.filter.from {
            at
        } else {
            let date = t.zone.to_datetime(self.first.unwrap_or(t.now)).date();
            t.zone.to_timestamp(date.at(0, 0, 0, 0)).map_err(invalid)?
        };
        let mut start = day(from, t)?;
        let last = if let Some(to) = q.filter.to {
            to.checked_sub(Duration::from_nanos(1)).map_err(invalid)?
        } else {
            t.now
        };
        let mut end = day(last, t)?;
        if q.period == "all"
            && let Some((&latest, _)) = self.cells.last_key_value()
        {
            end = end.max(latest);
        }
        let hours = hourly(q, t);
        let step = if !rolling && end - start >= 60 { 7 } else { 1 };
        let bucket = if hours {
            start = 0;
            end = last.duration_since(from).as_secs() / 3600;
            "hour"
        } else if step == 7 {
            start -= i64::from(
                t.zone
                    .to_datetime(from)
                    .date()
                    .weekday()
                    .to_monday_zero_offset(),
            );
            "week"
        } else {
            "day"
        };
        if (end - start) / step >= 100_000 {
            return Err(Error::Invalid("usage chart range"));
        }
        let mut points = vec![];
        let kept = self.totals.top();
        for i in (start..=end).step_by(step as usize) {
            let at = if hours {
                from.checked_add(Duration::from_secs(i as u64 * 3600))
                    .map_err(invalid)?
            } else {
                stamp(i, t, from)?
            };
            let mut pt = self.cells.remove(&i).unwrap_or_default();
            for (_, other) in self.cells.range(i + 1..i + step) {
                pt.sum.merge(&other.sum);
                pt.by.merge(&other.by);
            }
            let dt = t.zone.to_datetime(at);
            let mut v = pt.sum.value();
            let stamp = Record::start(at, t.zone).time;
            if points.is_empty() && q.summary {
                out["since"] = json!(stamp);
            }
            v["time"] = json!(stamp);
            v["label"] = json!(if hours {
                format!("{:02}", dt.hour())
            } else {
                format!("{} {}", dt.strftime("%b"), dt.day())
            });
            if !q.summary {
                v["by"] = pt.by.parts(&kept);
            }
            points.push(v);
        }
        out["bucket"] = json!(bucket);
        out["series"] = Value::Array(points);
        Ok(())
    }
}

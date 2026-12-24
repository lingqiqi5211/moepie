use std::time::Duration;

use jiff::{Timestamp, ToSpan, civil::Date, tz::TimeZone};
use rusqlite::Connection;

use super::{Error, Filter, Point, Unit, aggregate, query::Selection};

/// Use the reader's IANA name, falling back to this machine's local zone.
pub fn viewer_zone(name: &str) -> TimeZone {
    match name {
        "" | "Local" => TimeZone::system(),
        name => TimeZone::get(name).unwrap_or_else(|_| TimeZone::system()),
    }
}

fn invalid(_: jiff::Error) -> Error {
    Error::Invalid("usage date outside the calendar")
}

fn midnight(date: Date, zone: &TimeZone) -> Result<Timestamp, Error> {
    zone.to_timestamp(date.at(0, 0, 0, 0)).map_err(invalid)
}

impl Filter {
    /// Both dates included, in either order, just like 0.1.17 RangeOf.
    pub fn days(a: Date, b: Date, zone: &TimeZone) -> Result<Self, Error> {
        Ok(Self {
            from: Some(midnight(a.min(b), zone)?),
            to: Some(midnight(a.max(b).tomorrow().map_err(invalid)?, zone)?),
            ..Self::default()
        })
    }

    /// The 1, 7 and 30 day presets include today, even before a day has
    /// elapsed. Supply `now` from the caller's Clock.
    pub fn calendar(now: Timestamp, days: u16, zone: &TimeZone) -> Result<Self, Error> {
        let back = days
            .checked_sub(1)
            .ok_or(Error::Invalid("zero calendar days"))?;
        let today = zone.to_datetime(now).date();
        Self::days(
            today.checked_sub(i32::from(back).days()).map_err(invalid)?,
            today,
            zone,
        )
    }
}

pub(super) fn series(
    db: &Connection,
    filter: &Filter,
    unit: Unit,
    zone: &TimeZone,
    after: Option<i64>,
) -> Result<Vec<Point>, Error> {
    const MAX_POINTS: usize = 100_000;
    let (Some(from), Some(to)) = (filter.from, filter.to) else {
        return Err(Error::Invalid("series requires both bounds"));
    };
    if from > to {
        return Err(Error::Invalid("reversed usage interval"));
    }
    if from == to {
        return Ok(Vec::new());
    }
    let mut start = midnight(zone.to_datetime(from).date(), zone)?;
    let hour = Duration::from_secs(3600);
    if unit == Unit::Hour {
        // Advance in elapsed hours from local midnight, so repeated hours
        // have different starts and a missing spring hour gets no point.
        let elapsed = (from.as_second() - start.as_second()).div_euclid(3600);
        start = start.checked_add(elapsed.hours()).map_err(invalid)?;
    }
    let mut points = Vec::new();
    let mut part = filter.clone();
    while start < to {
        if points.len() >= MAX_POINTS {
            return Err(Error::Invalid("too many usage points"));
        }
        let next = match unit {
            Unit::Hour => start.checked_add(hour).map_err(invalid)?,
            Unit::Day => midnight(
                zone.to_datetime(start).date().tomorrow().map_err(invalid)?,
                zone,
            )?,
        };
        if next <= start {
            return Err(Error::Invalid("non-advancing usage interval"));
        }
        part.from = Some(start.max(from));
        part.to = Some(next.min(to));
        let mut selection = Selection::new(&part)?;
        if let Some(id) = after {
            selection.after(id);
        }
        let totals = aggregate::totals(db, &selection)?;
        points.push(Point { start, totals });
        start = next;
    }
    Ok(points)
}

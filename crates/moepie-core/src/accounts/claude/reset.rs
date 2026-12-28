//! Claude Code prints wall times without a date or year. A bare time only
//! rolls into tomorrow if that reading fits the allowance window.

use crate::clock::{TimeZone, Timestamp};
use jiff::civil::{Date, Time};
use regex_lite::Regex;
use std::{sync::LazyLock, time::Duration};

static RESET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:([A-Za-z]{3}) ([0-9]{1,2})(?:, ([0-9]{4}))?(?: at|,) )?([0-9]{1,2})(?::([0-9]{2}))?([AaPp][Mm])$").unwrap()
});

fn readings(zone: &TimeZone, date: Date, time: Time) -> impl Iterator<Item = Timestamp> + '_ {
    let dt = date.to_datetime(time);
    let ambiguous = zone.to_ambiguous_timestamp(dt);
    // Round-trip both candidates. A skipped clock time has neither, a
    // repeated one has both, including half-hour transitions.
    [ambiguous.earlier(), ambiguous.later()]
        .into_iter()
        .flatten()
        .filter(move |&t| zone.to_datetime(t) == dt)
}

pub(super) fn reset(
    text: &str,
    now: Timestamp,
    local: &TimeZone,
    span: Duration,
) -> Option<Timestamp> {
    let (text, zone) = match text
        .trim()
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once('('))
    {
        Some((s, tz)) => (
            s.trim(),
            TimeZone::get(tz).unwrap_or_else(|_| local.clone()),
        ),
        None => (text.trim(), local.clone()),
    };
    let parts = RESET.captures(text)?;
    let hour: i8 = parts[4].parse().ok()?;
    if !(1..=12).contains(&hour) {
        return None;
    }
    let hour = hour % 12
        + if parts[6].eq_ignore_ascii_case("pm") {
            12
        } else {
            0
        };
    let minutes = parts.get(5).map_or("0", |m| m.as_str()).parse().ok()?;
    let time = Time::new(hour, minutes, 0, 0).ok()?;
    let today = zone.to_datetime(now).date();
    let latest = now.checked_add(span + Duration::from_secs(7200)).ok()?;
    let mut past = None;
    if let Some(month) = parts.get(1) {
        let month = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ]
        .iter()
        .position(|m| m.eq_ignore_ascii_case(month.as_str()))? as i8
            + 1;
        let day = parts[2].parse().ok()?;
        if let Some(year) = parts.get(3) {
            let date = Date::new(year.as_str().parse().ok()?, month, day).ok()?;
            return readings(&zone, date, time).next();
        }
        for year in today.year() - 1..=today.year() + 1 {
            let Ok(date) = Date::new(year, month, day) else {
                continue;
            };
            for t in readings(&zone, date, time) {
                if t < now {
                    past = Some(t);
                } else if t <= latest {
                    return Some(t);
                }
            }
        }
    } else {
        let yesterday = today.yesterday().ok()?;
        let tomorrow = today.tomorrow().ok()?;
        for day in [
            yesterday.yesterday().ok()?,
            yesterday,
            today,
            tomorrow,
            tomorrow.tomorrow().ok()?,
        ] {
            for t in readings(&zone, day, time) {
                if t < now {
                    past = Some(t);
                } else if t <= latest {
                    return Some(t);
                }
            }
        }
    }
    past
}

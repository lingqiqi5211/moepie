use super::{Vendor, timing_words::*};
use jiff::{
    Timestamp,
    civil::DateTime,
    tz::{Offset, TimeZone},
};
use regex::Captures;
use reqwest::header::HeaderMap;
use serde_json::{Value, value::RawValue};
use std::{collections::BTreeMap, time::Duration};

pub(super) const HOUR: Duration = Duration::from_secs(3600);
pub(super) const DAY: Duration = Duration::from_secs(86400);
pub(super) fn header<'a>(h: &'a HeaderMap, k: &str) -> &'a str {
    h.get(k).and_then(|v| v.to_str().ok()).unwrap_or("")
}
pub(super) fn remaining(t: Timestamp, now: Timestamp) -> Option<Duration> {
    (t > now)
        .then(|| Duration::try_from(t.duration_since(now)).ok())
        .flatten()
}
pub(super) fn epoch(s: i64, now: Timestamp) -> Option<Duration> {
    remaining(Timestamp::from_second(s).ok()?, now)
}
fn positive(d: Duration) -> Option<Duration> {
    (!d.is_zero()).then_some(d)
}
fn seconds(n: f64) -> Option<Duration> {
    if !n.is_finite() || n <= 0. {
        return None;
    }
    positive(Duration::from_nanos((n * 1e9) as u64))
}
fn wait(v: &str, now: Timestamp) -> Option<Duration> {
    if let Ok(n) = v.parse() {
        return seconds(n);
    }
    remaining(
        Timestamp::try_from(httpdate::parse_http_date(v).ok()?).ok()?,
        now,
    )
}

// Go duration strings use successive numeric components, each with its own unit.
fn duration(v: &str) -> Option<Duration> {
    let mut s = v.strip_prefix('+').unwrap_or(v);
    let mut d = Duration::ZERO;
    while !s.is_empty() {
        let end = s.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let n: f64 = s[..end].parse().ok()?;
        s = &s[end..];
        let (unit, factor) = [
            ("ms", 1e6),
            ("us", 1e3),
            ("µs", 1e3),
            ("μs", 1e3),
            ("ns", 1.),
            ("s", 1e9),
            ("m", 60e9),
            ("h", 3600e9),
        ]
        .into_iter()
        .find(|(k, _)| s.starts_with(k))?;
        s = &s[unit.len()..];
        d = d.checked_add(Duration::from_nanos((n * factor) as u64))?;
    }
    positive(d).filter(|d| d.as_nanos() <= i64::MAX as u128)
}

pub fn retry_after(headers: &HeaderMap, now: Timestamp) -> Option<Duration> {
    let ms = header(headers, "retry-after-ms")
        .parse::<f64>()
        .ok()
        .and_then(|n| seconds(n / 1000.));
    ms.or_else(|| wait(header(headers, "retry-after"), now))
        .or_else(|| {
            headers.keys().find_map(|name| {
                let k = name.as_str();
                if !k.contains("ratelimit") || !k.contains("reset") {
                    return None;
                }
                if let Some(base) = k.strip_suffix("-reset")
                    && base.contains("ratelimit-unified")
                    && header(headers, &format!("{base}-status")) != "rejected"
                {
                    return None;
                }
                let v = header(headers, k);
                v.parse()
                    .ok()
                    .and_then(|t| remaining(t, now))
                    .or_else(|| duration(v))
                    .or_else(|| {
                        let n = v.parse::<i64>().ok()?;
                        if n > 1_000_000_000_000 {
                            remaining(Timestamp::from_millisecond(n).ok()?, now)
                        } else {
                            epoch(n, now).filter(|_| n > 1_000_000_000)
                        }
                    })
            })
        })
        .map(|d| d.min(HOUR))
}
/// Apply only to the outward reply. Internal backoff uses the original headers.
pub fn cap_retry_after(h: &mut HeaderMap, seconds: u32, now: Timestamp) {
    if seconds == 0 {
        return;
    }
    let cap = u64::from(seconds);
    if header(h, "retry-after-ms")
        .parse::<f64>()
        .is_ok_and(|n| n > (cap * 1000) as f64)
    {
        h.insert("retry-after-ms", (cap * 1000).into());
    }
    if wait(header(h, "retry-after"), now).is_some_and(|d| d > Duration::from_secs(cap)) {
        h.insert("retry-after", cap.into());
    }
}
fn number(m: &Captures<'_>, i: usize) -> u64 {
    m.get(i).and_then(|x| x.as_str().parse().ok()).unwrap_or(0)
}
pub(super) fn span(m: Captures<'_>) -> Option<Duration> {
    let n = number(&m, 1)
        .checked_mul(1440)?
        .checked_add(number(&m, 2).checked_mul(60)?)?
        .checked_add(number(&m, 3))?;
    (1..=10080)
        .contains(&n)
        .then(|| Duration::from_secs(n * 60))
}
pub(super) fn after(s: &str) -> Option<Duration> {
    if let Some(d) = RESETS_IN_WORDS.captures(s).and_then(span) {
        return Some(d);
    }
    if let Some(m) = QUOTA_RESET_AFTER.captures(s)
        && let Some(d) = duration(&m[1]).filter(|d| *d <= DAY * 7)
    {
        return Some(d);
    }
    let m = SOON_WORDS.captures(s)?;
    if let Some(n) = m.get(1) {
        seconds(n.as_str().parse().ok()?)
    } else {
        positive(Duration::from_secs(
            number(&m, 2).checked_mul(if &m[3] == "分钟" { 60 } else { 1 })?,
        ))
    }
}
pub(super) fn back_in(s: &str) -> Option<Duration> {
    after(s).or_else(|| TRY_AGAIN_IN.captures(s).and_then(span))
}
fn written(s: &str, now: Timestamp, zhipu: bool) -> Option<Duration> {
    let m = if zhipu {
        ZHIPU_RESETS.captures(s)?
    } else {
        RESETS_WHEN.captures(s)?
    };
    let offset = if zhipu {
        let suffix = m[7].trim_start_matches(' ').to_ascii_uppercase();
        if suffix.starts_with([':', '+', '-', 'Z'])
            || suffix.starts_with("UTC")
            || suffix.starts_with("GMT")
            || suffix.as_bytes().first().is_some_and(u8::is_ascii_digit)
        {
            return None;
        }
        8 * 3600
    } else {
        let i = if m.get(7).is_some() { 7 } else { 10 };
        let h = number(&m, i + 1);
        let min = number(&m, i + 2);
        if h > 14 || min > 59 {
            return None;
        }
        (h * 3600 + min * 60) as i32 * if &m[i] == "-" { -1 } else { 1 }
    };
    let dt = DateTime::new(
        number(&m, 1) as i16,
        number(&m, 2) as i8,
        number(&m, 3) as i8,
        number(&m, 4) as i8,
        number(&m, 5) as i8,
        number(&m, 6) as i8,
        0,
    )
    .ok()?;
    let t = Offset::from_seconds(offset).ok()?.to_timestamp(dt).ok()?;
    remaining(t, now).filter(|d| *d <= DAY * if MONTHLY_WORDS.is_match(s) { 35 } else { 7 })
}

pub(super) fn reset(vendor: Vendor, s: &str, json: &Value, now: Timestamp) -> Option<Duration> {
    if let Some(m) = RESETS_WORDS.captures(s)
        && let Some(d) = epoch(number(&m, 1) as i64, now)
    {
        return Some(d);
    }
    let e = &json["error"];
    if ["resets_at", "resets_in_seconds"]
        .iter()
        .all(|k| e[*k].is_null() || e[*k].is_i64())
    {
        if let Some(d) = e["resets_at"]
            .as_i64()
            .filter(|n| *n > 0)
            .and_then(|n| epoch(n, now))
        {
            return Some(d);
        }
        if let Some(n) = e["resets_in_seconds"].as_u64().filter(|n| *n > 0) {
            return Some(Duration::from_secs(n));
        }
    }
    written(s, now, false)
        .or_else(|| {
            if vendor == Vendor::Zhipu {
                written(s, now, true)
            } else {
                None
            }
        })
        .or_else(|| after(s))
}
pub fn resets_at(vendor: Vendor, body: &[u8], now: Timestamp) -> Option<Duration> {
    let (_, json) = super::wire::parse(body);
    let s = decoded(body, &json);
    reset(vendor, &s, &json, now)
}
pub(super) fn decoded(body: &[u8], json: &Value) -> String {
    fn append(v: &Value, out: &mut String) {
        match v {
            Value::String(s) => {
                out.push('\n');
                out.push_str(s)
            }
            Value::Array(a) => a.iter().for_each(|v| append(v, out)),
            Value::Object(o) => o.values().for_each(|v| append(v, out)),
            _ => {}
        }
    }
    let head = super::wire::bounded(body);
    let mut s = String::from_utf8_lossy(head).into_owned();
    if head.len() == body.len() && s.contains("\\u") {
        append(json, &mut s)
    }
    if head.len() < body.len() || super::wire::prefix(&s).len() < s.len() {
        // A long body may echo the request ahead of its message.
        s.insert_str(0, &format!("{}\n", super::wire::said(json).unwrap_or("")));
    }
    let cut = super::wire::prefix(&s);
    // The caller knows when the body was cut. Decoded strings end at a word.
    let s = if head.len() == body.len() && cut.len() < s.len() {
        super::redact::whole_words(cut)
    } else {
        cut
    };
    s.replace(
        "while the credits route takes the same sign-in, so the account is not signed out",
        "",
    )
}

pub fn next_reset(clock: &str, now: Timestamp, local: &TimeZone) -> Option<Timestamp> {
    let s = clock.trim();
    let (time, zone) = s.split_at(s.find(['+', '-', 'Z', 'z']).unwrap_or(s.len()));
    let (h, m) = time.split_once(':')?;
    if m.len() != 2 {
        return None;
    }
    let time = jiff::civil::Time::new(h.parse().ok()?, m.parse().ok()?, 0, 0).ok()?;
    let tz = match zone {
        "" => local.clone(),
        "z" | "Z" => TimeZone::UTC,
        _ if zone.len() == 6 && zone.starts_with(['+', '-']) && zone.as_bytes()[3] == b':' => {
            let h: u8 = zone.get(1..3)?.parse().ok()?;
            let m: u8 = zone.get(4..)?.parse().ok()?;
            if h > 24 || m > 59 {
                return None;
            }
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            TimeZone::fixed(
                Offset::from_seconds(sign * (i32::from(h) * 3600 + i32::from(m) * 60)).ok()?,
            )
        }
        _ => return None,
    };
    let date = tz.to_datetime(now).date();
    let t = tz.to_timestamp(date.to_datetime(time)).ok()?;
    if t > now {
        Some(t)
    } else {
        tz.to_timestamp(date.tomorrow().ok()?.to_datetime(time))
            .ok()
    }
}
pub fn held_clock(t: Timestamp, now: Timestamp, zone: &TimeZone) -> String {
    let dt = zone.to_datetime(t);
    let format = if dt.date() == zone.to_datetime(now).date() {
        "%H:%M"
    } else {
        "%b %-d %H:%M"
    };
    let off = zone.to_offset(t).seconds();
    let mut s = format!(
        "{} UTC{}{}",
        dt.strftime(format),
        if off < 0 { "-" } else { "+" },
        off.abs() / 3600
    );
    let m = off.abs() % 3600 / 60;
    if m > 0 {
        s.push_str(&format!(":{m:02}"))
    }
    s
}

pub fn token_floor(message: &str) -> Option<u32> {
    let m = TOO_FEW_TOKENS.captures(message)?;
    let n: u32 = m[2].parse().ok()?;
    if n > 1024 {
        return None;
    }
    let floor = n + u32::from(!m[1].eq_ignore_ascii_case("at least") && !m[1].ends_with('='));
    (floor > 0).then_some(floor)
}
/// Use raw values so adjusting a token limit cannot round unrelated numbers.
pub fn with_token_floor(body: &[u8], floor: u32) -> Option<Vec<u8>> {
    type Object = BTreeMap<String, Box<RawValue>>;
    fn raise(obj: &mut Object, k: &str, floor: u32) -> bool {
        let Some(v) = obj.get_mut(k) else {
            return false;
        };
        if v.get() == "null" || v.get().parse::<i64>().is_ok_and(|n| n < i64::from(floor)) {
            *v = RawValue::from_string(floor.to_string()).expect("valid number");
            return true;
        }
        false
    }
    if floor == 0 {
        return None;
    }
    let mut obj: Object = serde_json::from_slice(body).ok()?;
    let mut changed = false;
    for k in ["max_tokens", "max_completion_tokens", "max_output_tokens"] {
        changed |= raise(&mut obj, k, floor);
    }
    if let Some(raw) = obj.get_mut("generationConfig")
        && let Ok(mut config) = serde_json::from_str(raw.get())
        && raise(&mut config, "maxOutputTokens", floor)
    {
        *raw = serde_json::value::to_raw_value(&config).ok()?;
        changed = true;
    }
    changed.then(|| serde_json::to_vec(&obj).ok()).flatten()
}

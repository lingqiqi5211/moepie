//! Validation shared by clients of POST /v1/magpie/usage/requests. The
//! transport still needs to limit the body before buffering it.
use std::{collections::BTreeMap, fmt, sync::LazyLock};

use jiff::{
    Timestamp,
    tz::{Offset, TimeZone},
};
use regex_lite::Regex;
use serde::de::{Deserializer, SeqAccess, Visitor};
use serde_json::value::RawValue;

use super::{CompletedCall, Record};

pub const MAX_REPORT_BYTES: usize = 32 << 20;
pub const MAX_REPORT_RECORDS: usize = 5000;
const TOKENS: i64 = 100_000_000;
const MILLIS: i64 = 86_400_000;
const FIELDS: [&str; 20] = [
    "t",
    "agent",
    "provider",
    "model",
    "in",
    "out",
    "cache_read",
    "cache_write",
    "cache_write_1h",
    "reasoning",
    "ms",
    "ttft_ms",
    "first_text_ms",
    "flow_ms",
    "status",
    "rid",
    "cost",
    "effort",
    "session",
    "err",
];

#[derive(Debug, thiserror::Error)]
#[error("record {index}: {field}: {message}")]
pub struct IngestFault {
    /// -1 for the entire body. Omit index in the HTTP error in that case.
    pub index: i32,
    pub field: String,
    pub message: String,
}
fn fault(index: i32, field: &str, message: impl Into<String>) -> IngestFault {
    IngestFault {
        index,
        field: field.into(),
        message: message.into(),
    }
}

/// Only the validator can construct a batch. No client-supplied source,
/// gateway key or issuer is allowed through to the ledger.
#[derive(Debug)]
pub struct ReportedBatch(pub(super) Vec<CompletedCall>);

// Count the entire array to report its size, but never allocate a slot for
// every byte of an oversized array of small values.
struct Bounded;
impl<'de> Visitor<'de> for Bounded {
    type Value = (Vec<&'de RawValue>, usize);
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array of records")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut items = Vec::new();
        let mut count = 0;
        while let Some(raw) = seq.next_element::<&RawValue>()? {
            count += 1;
            if count <= MAX_REPORT_RECORDS {
                items.push(raw);
            }
        }
        Ok((items, count))
    }
}

pub fn parse_reported(body: &[u8], now: Timestamp) -> Result<ReportedBatch, IngestFault> {
    let invalid = |msg: &str| fault(-1, "body", msg);
    if body.len() > MAX_REPORT_BYTES {
        return Err(invalid(&format!(
            "the body is over {MAX_REPORT_BYTES} bytes: send at most {MAX_REPORT_RECORDS} records a post"
        )));
    }
    let input = String::from_utf8_lossy(body);
    let body = input.trim();
    let raws = match body.as_bytes().first() {
        Some(b'[') => {
            let bad_array =
                |e: serde_json::Error| invalid(&format!("not a JSON array of records: {e}"));
            let mut de = serde_json::Deserializer::from_str(body);
            let (raws, count) = de.deserialize_seq(Bounded).map_err(bad_array)?;
            de.end().map_err(bad_array)?;
            if count == 0 {
                return Err(invalid("the array has no records"));
            }
            if count > MAX_REPORT_RECORDS {
                return Err(invalid(&format!(
                    "{count} records: send at most {MAX_REPORT_RECORDS} a post"
                )));
            }
            raws
        }
        Some(b'{') => {
            vec![serde_json::from_str(body).map_err(|_| fault(0, "record", "not a JSON object"))?]
        }
        _ => return Err(invalid("send a JSON record, or an array of them")),
    };
    raws.into_iter()
        .enumerate()
        .map(|(i, raw)| parse_record(i as i32, raw.get(), now))
        .collect::<Result<_, _>>()
        .map(ReportedBatch)
}

// Go parses an RFC3339Nano time with an optional fraction (even more than
// nine digits, truncated), a one- or two-digit hour and an explicit zone.
fn start(s: &str) -> Option<Record> {
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^([0-9]{4}-[0-9]{2}-[0-9]{2}T)([0-9]{1,2})(:[0-9]{2}:[0-5][0-9])",
            r"(?:[.,]([0-9]+))?(Z|[+-][0-9]{2}:[0-9]{2})$"
        ))
        .unwrap()
    });
    let m = DATE.captures(s)?;
    let hour: u8 = m[2].parse().ok()?;
    if hour >= 24 {
        return None;
    }
    let offset = &m[5];
    let seconds = if offset == "Z" {
        0
    } else {
        let h: i32 = offset[1..3].parse().ok()?;
        let min: i32 = offset[4..].parse().ok()?;
        if h > 24 || min > 60 {
            return None;
        }
        (h * 3600 + min * 60) * if offset.starts_with('-') { -1 } else { 1 }
    };
    let fraction = m.get(4).map_or("0", |s| &s.as_str()[..s.len().min(9)]);
    let local: Timestamp = format!("{}{hour:02}{}.{fraction}Z", &m[1], &m[3])
        .parse()
        .ok()?;
    let at = Timestamp::new(
        local.as_second() - i64::from(seconds),
        local.subsec_nanosecond(),
    )
    .ok()?;
    Some(Record::start(
        at,
        &TimeZone::fixed(Offset::from_seconds(seconds).ok()?),
    ))
}

fn parse_record(i: i32, raw: &str, now: Timestamp) -> Result<CompletedCall, IngestFault> {
    let bad = |k: &str, msg: &str| fault(i, k, msg);
    let fields: BTreeMap<String, &RawValue> =
        serde_json::from_str(raw).map_err(|_| bad("record", "not a JSON object"))?;
    for k in fields.keys() {
        if !FIELDS.contains(&k.as_str()) {
            return Err(bad(
                k,
                &format!(
                    "not a field a reported record takes ({})",
                    FIELDS.join(", ")
                ),
            ));
        }
    }
    let value = |k: &str| fields.get(k).map(|v| v.get()).filter(|s| *s != "null");
    let text = |k: &str, required: bool| -> Result<String, IngestFault> {
        let s: String = serde_json::from_str(value(k).unwrap_or("\"\""))
            .map_err(|_| bad(k, "must be a string"))?;
        let s = s.trim();
        if required && s.is_empty() {
            return Err(bad(k, "required"));
        }
        if k == "err" {
            return Ok(s[..s.floor_char_boundary(4096)].into());
        }
        if s.chars().count() > 256 {
            return Err(bad(k, "longer than 256 characters"));
        }
        if s.bytes().any(|b| b.is_ascii_control()) {
            return Err(bad(k, "has a control character"));
        }
        Ok(s.into())
    };
    let number = |k: &str, max: i64| -> Result<i64, IngestFault> {
        let Some(s) = value(k) else {
            return if k == "status" {
                Err(bad(k, "required"))
            } else {
                Ok(0)
            };
        };
        if !matches!(s.as_bytes()[0], b'-' | b'0'..=b'9') {
            return Err(bad(k, "must be a number"));
        }
        let n: i64 = s.parse().map_err(|_| bad(k, "must be a whole number"))?;
        if n < 0 {
            return Err(bad(k, "must not be negative"));
        }
        if n > max {
            return Err(bad(k, &format!("over {max}, more than one call can be")));
        }
        Ok(n)
    };
    let request_id = text("rid", true)?;
    let agent = text("agent", true)?;
    let provider = text("provider", true)?;
    let model = text("model", true)?;
    let effort = text("effort", false)?;
    let session = text("session", false)?;
    let error = text("err", false)?;
    let time: String = serde_json::from_str(value("t").ok_or_else(|| bad("t", "required"))?)
        .map_err(|_| bad("t", "must be an RFC 3339 time, as a string"))?;
    let invalid_time = || bad("t", "must be an RFC 3339 time (2026-10-13T08:00:00Z)");
    let base = start(&time).ok_or_else(invalid_time)?;
    let at: Timestamp = base.time.parse().map_err(|_| invalid_time())?;
    if at.as_nanosecond() > now.as_nanosecond() + 3_600_000_000_000 {
        return Err(bad("t", "is in the future"));
    }
    if at.as_second() < 946684800 {
        return Err(bad(
            "t",
            "is before 2000-01-01T00:00:00Z, the earliest a call may be dated",
        ));
    }
    let mut r = Record {
        request_id,
        agent,
        provider,
        model,
        effort,
        session,
        error,
        source: "reported".into(),
        input: number("in", TOKENS)?,
        output: number("out", TOKENS)?,
        cache_read: number("cache_read", TOKENS)?,
        cache_write: number("cache_write", TOKENS)?,
        cache_write_1h: number("cache_write_1h", TOKENS)?,
        reasoning: number("reasoning", TOKENS)?,
        ..base
    };
    if r.cache_write_1h > r.cache_write {
        return Err(bad(
            "cache_write_1h",
            "more than cache_write, which counts it",
        ));
    }
    r.ms = number("ms", MILLIS)?;
    r.ttft_ms = number("ttft_ms", MILLIS)?;
    r.first_text_ms = number("first_text_ms", MILLIS)?;
    let timed = value("ms").is_some();
    if timed && r.first_text_ms > r.ms {
        return Err(bad(
            "first_text_ms",
            "after ms, the end of the call it is in",
        ));
    }
    if r.first_text_ms > 0 && r.first_text_ms < r.ttft_ms {
        return Err(bad(
            "first_text_ms",
            "before ttft_ms: the first text is content too, so it can't come before the first content",
        ));
    }
    r.flow_ms = number("flow_ms", MILLIS)?;
    if timed && r.flow_ms > r.ms * 10 / 8 + 1 {
        return Err(bad(
            "flow_ms",
            "over ms×10/8: the content took longer to come than the call took",
        ));
    }
    r.status = number("status", 599)?;
    if r.status < 100 {
        return Err(bad("status", "must be an HTTP status, 100 to 599"));
    }
    if let Some(v) = value("cost") {
        let cost: f64 =
            serde_json::from_str(v).map_err(|_| bad("cost", "must be a number of USD"))?;
        if cost < 0. {
            return Err(bad("cost", "must not be negative"));
        }
        if cost > 10_000. {
            return Err(bad("cost", "over 10000 USD, more than one call can cost"));
        }
        r.cost = Some(cost);
    }
    r.recorded().map_err(|_| invalid_time())
}

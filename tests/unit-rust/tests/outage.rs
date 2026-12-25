use jiff::{Timestamp, tz::TimeZone};
use moepie_core::outage::*;
use reqwest::header::HeaderMap;
use std::time::Duration;
fn now() -> Timestamp {
    "2026-01-01T00:00:00Z".parse().unwrap()
}
fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}
#[test]
fn retry_headers() {
    let mut h = HeaderMap::new();
    let t = now();
    for (k, v, n) in [
        ("retry-after", "1.25", 1250),
        ("retry-after", "Thu, 01 Jan 2026 00:01:00 GMT", 60000),
        ("retry-after", "3601", 3600000),
        ("retry-after-ms", "0.5", 0),
        ("retry-after-ms", "1234.5", 1234),
    ] {
        h.insert(k, v.parse().unwrap());
        assert_eq!(retry_after(&h, t).unwrap().as_millis(), n);
    }
    cap_retry_after(&mut h, 1, t);
    assert_eq!(h["retry-after"], "1");
    assert_eq!(h["retry-after-ms"], "1000");
    h.clear();
    h.insert(
        "anthropic-ratelimit-unified-reset",
        "1767225660".parse().unwrap(),
    );
    assert_eq!(retry_after(&h, t), None);
    h.insert(
        "anthropic-ratelimit-unified-status",
        "rejected".parse().unwrap(),
    );
    assert_eq!(retry_after(&h, t), Some(secs(60)));
    h.clear();
    for (v, n) in [
        ("1m2.5s", 62500),
        ("2026-01-01T01:01:00+01:00", 60000),
        ("900ms", 900),
    ] {
        h.insert("x-ratelimit-reset-tokens", v.parse().unwrap());
        assert_eq!(retry_after(&h, t).unwrap().as_millis(), n);
    }
}
#[test]
fn written_resets() {
    let t = now();
    for (s, n) in [
        ("resets in 1 day 2 hours 3 minutes", 93780),
        ("quota will reset after 1h2m3s", 3723),
        ("2分钟后", 120),
        ("reset at 2026-1-1 06:45:00 UTC+5:45.", 3600),
        ("将于2026-01-01 08:01:00 +0800 CST 重置", 60),
        ("limit reached|1767225610", 10),
        (r#"{"error":{"resets_at":123,"resets_in_seconds":12}}"#, 12),
        ("monthly resets at 2026-01-31 00:00:00 UTC+0.", 2592000),
    ] {
        assert_eq!(
            resets_at(Vendor::Other, s.as_bytes(), t),
            Some(secs(n)),
            "{s}"
        );
    }
    for s in [
        "Your limit will reset at 2026-01-01 08:01",
        "您的限额将在2026-01-01 08:01:00重置",
    ] {
        assert_eq!(resets_at(Vendor::Zhipu, s.as_bytes(), t), Some(secs(60)));
        assert_eq!(resets_at(Vendor::Other, s.as_bytes(), t), None);
    }
    for s in [
        "Your limit will reset at 2026-01-01 08:01Z",
        "resets at 2026-1-31 08:01:00 UTC+8.",
        "resets at 2026-1-1 08:01:00 UTC+15.",
        "resets in 8 days",
        "Your limit will reset at 2026-01-01 24:01",
    ] {
        assert_eq!(resets_at(Vendor::Zhipu, s.as_bytes(), t), None, "{s}");
    }
    assert_eq!(
        next_reset("08:00+08:00", t, &TimeZone::UTC),
        Some(t + secs(86400))
    );
    assert_eq!(
        held_clock(t + secs(90000), t, &TimeZone::UTC),
        "Jan 2 01:00 UTC+0"
    );
}
#[test]
fn token_floor() {
    for (s, want) in [
        ("max_tokens must be greater than 1", Some(2)),
        ("max_output_tokens >= 8", Some(8)),
        ("max_completion_tokens at least 4", Some(4)),
        ("max_tokens >1025", None),
    ] {
        assert_eq!(moepie_core::outage::token_floor(s), want);
    }
    let raised=with_token_floor(br#"{"max_tokens":1,"max_output_tokens":10,"generationConfig":{"maxOutputTokens":2},"id":1234567890123456789012}"#,4).unwrap();
    let text = String::from_utf8(raised).unwrap();
    assert!(text.contains("1234567890123456789012"));
    assert!(text.contains("\"max_tokens\":4"));
    assert!(text.contains("\"maxOutputTokens\":4"));
    assert!(text.contains("\"max_output_tokens\":10"));
    assert!(with_token_floor(text.as_bytes(), 4).is_none());
}

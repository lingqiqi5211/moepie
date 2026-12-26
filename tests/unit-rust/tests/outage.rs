#[path = "outage/blame.rs"]
mod blame;
#[path = "outage/cases.rs"]
mod cases;
#[path = "outage/edges.rs"]
mod edges;
#[path = "outage/persistence.rs"]
mod persistence;
#[path = "outage/pressure.rs"]
mod pressure;
#[path = "outage/redaction.rs"]
mod redaction;
#[path = "outage/relay.rs"]
mod relay;
#[path = "outage/replies.rs"]
mod replies;
#[path = "outage/state.rs"]
mod state;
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
fn target() -> Target<'static> {
    Target {
        key: "sample#id",
        model: "alpha",
        ..Default::default()
    }
}
fn decide(t: Target<'_>, code: u16, s: &str, at: Timestamp, table: &RestTable) -> Decision {
    classify(
        t,
        Reply {
            status: code,
            body: s.as_bytes(),
            headers: &HeaderMap::new(),
            now: at,
        },
        &Options::default(),
        table,
    )
    .unwrap()
}
fn one(code: u16, s: &str) -> Decision {
    decide(target(), code, s, now(), &RestTable::default())
}
fn save(table: &mut RestTable, dir: &std::path::Path, at: Timestamp) {
    persistence::flush(table, &mut Served::default(), dir, at);
}
#[test]
fn vendor_scope() {
    use Reason::*;
    use Vendor::*;
    for (v, agent, status, s, expected) in [
        (
            DashScope,
            "",
            429,
            "Allocated quota exceeded, please increase your quota limit",
            Rate,
        ),
        (Copilot, "copilot", 402, "payment required", Quota),
        (Grok, "grok", 402, "usage balance exhausted", Quota),
        (
            WorkBuddy,
            "workbuddy",
            403,
            r#"{"data":{"code":11140}}"#,
            Restricted,
        ),
        (
            Claude,
            "claude",
            403,
            "This organization has been disabled",
            Restricted,
        ),
        (
            Antigravity,
            "antigravity",
            403,
            "disabled in this account for violation of Terms of Service",
            Restricted,
        ),
        (
            Gemini,
            "gemini",
            403,
            "disabled in this account for violation of Terms of Service",
            Restricted,
        ),
        (
            Nim,
            "",
            400,
            r#"{"detail":"Input rejected by content safety screening."}"#,
            Refused,
        ),
        (
            Zhipu,
            "",
            400,
            r#"{"error":{"code":"1301","message":"敏感内容"}}"#,
            Refused,
        ),
        (OpenCode, "", 401, "Model alpha is not supported", Unserved),
    ] {
        let t = Target {
            vendor: v,
            agent,
            ..target()
        };
        let d = decide(t, status, s, now(), &RestTable::default());
        assert_eq!(d.reason, expected, "{v:?}");
        assert_ne!(one(status, s).reason, expected, "{v:?}");
    }
}
#[test]
fn a_long_dashscope_window_is_not_a_rate() {
    let t = Target {
        vendor: Vendor::DashScope,
        ..target()
    };
    let said = "Allocated quota exceeded, please increase your quota limit";
    let why = |s: &str| decide(t, 429, s, now(), &RestTable::default()).reason;
    assert_eq!(why(said), Reason::Rate);
    // Words in a link say nothing about the window.
    assert_eq!(
        why(&format!("{said}: https://help.invalid/daily")),
        Reason::Rate
    );
    for long in [
        "per day",
        "每天",
        "(5 hours)",
        "Free allocated quota exceeded",
    ] {
        assert_eq!(why(&format!("{said} {long}")), Reason::Quota, "{long}");
    }
}
#[test]
fn model_scope() {
    use Vendor::*;
    for (v, agent, model, s) in [
        (
            Cline,
            "",
            "alpha",
            "Free limit reached on model. Try again in 3 hours",
        ),
        (
            Antigravity,
            "antigravity",
            "alpha",
            "individual quota reached",
        ),
        (
            OpenRouter,
            "",
            "alpha:free",
            r#"{"error":{"metadata":{"limit_source":"upstream_provider_shared_pool"}}}"#,
        ),
        (Claude, "claude", "alpha", "rate limited"),
        (Remote, "", "alpha", "rate limited"),
    ] {
        let t = Target {
            vendor: v,
            agent,
            model,
            ..target()
        };
        let get = |t| {
            decide(t, 429, s, now(), &RestTable::default())
                .rest
                .unwrap()
        };
        let r = get(t);
        assert_eq!(r.scope(), Scope::Model, "{v:?}");
        assert_eq!(
            get(Target {
                vendor: Other,
                agent: "",
                ..t
            })
            .scope(),
            Scope::Account,
            "{v:?}"
        );
        if v == Cline {
            assert_eq!(r.until, now() + secs(10800))
        }
    }
    for (name, want) in [
        ("alpha.", Scope::Model),
        ("alpha-2", Scope::Account),
        ("pre:alpha", Scope::Account),
        ("(alpha)", Scope::Model),
    ] {
        assert_eq!(
            one(429, &format!("quota exceeded {name}"))
                .rest
                .unwrap()
                .scope(),
            want
        )
    }
}
#[test]
fn request_or_model() {
    use Reason::*;
    for (status, body, why) in [
        (400, "invalid model", Unserved),
        (410, "model was retired", Unserved),
        (400, "context_length_exceeded", Overflow),
        (400, "unknown field", Shape),
        (400, "illegal api invocation", Prompt),
        (403, "unsupported_country_region_territory", Region),
        (422, r#"{"code":"cmd_zdr_no_providers"}"#, Zdr),
        (403, "response protection is unavailable", Protection),
        (502, "proxyconnect failure", Proxy),
    ] {
        let d = one(status, body);
        assert_eq!(d.reason, why, "{body}");
        assert_eq!(d.retired, status == 410);
        assert_eq!(d.rest.is_some(), why == Unserved);
        assert_eq!(
            d.class,
            match why {
                Unserved => FailureClass::Model,
                Proxy => FailureClass::Transient,
                _ => FailureClass::Request,
            }
        )
    }
}
#[test]
fn carried_errors() {
    for (s, code) in [
        (r#"{"error":{"message":"quota exceeded"}}"#, 429),
        // 0.1.17 inferred 502 here. A policy refusal has the same status as its SSE form.
        (r#"{"error":{"code":"cyber_policy","message":"x"}}"#, 400),
        (
            r#"data: {"error":{"message":"\u989d\u5ea6\u5df2\u7528\u5b8c","type":"invalid_request_error"}}"#,
            400,
        ),
        (
            r#"data: {"error":{"code":7,"message":"\u8be5\u6a21\u578b\u4e0d\u652f\u6301"}}"#,
            502,
        ),
        (r#"{"error":{"message":"down","status":503}}"#, 503),
        (
            "event: error\ndata: {\"error\":{\"message\":\"busy (HTTP 502)\"}}\n\n",
            502,
        ),
        (
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"rate limit\"}}}\n\n",
            429,
        ),
    ] {
        assert_eq!(one(200, s).status, code, "{s}")
    }
    for s in [
        r#"{"error":{},"choices":[{"message":{"content":"ok"}}]}"#,
        "data: {\"error\":false}\n\n",
        "data: [DONE]\n\n",
        r#"data: {"choices":[{"delta":{"content":"visible"},"finish_reason":"error"}]}"#,
        r#"data: {"candidates":[{"content":{"parts":[{"text":"visible"}]},"finishReason":"SAFETY"}]}"#,
        r#"{"error":""}"#,
    ] {
        assert!(
            classify(
                target(),
                Reply {
                    status: 200,
                    body: s.as_bytes(),
                    headers: &HeaderMap::new(),
                    now: now()
                },
                &Options::default(),
                &RestTable::default()
            )
            .is_none()
        )
    }
    assert!(empty_reply(
        br#"{"status":"completed","output":[{"type":"message","content":[]}]}"#
    ));
    assert!(!empty_reply(
        br#"{"status":"completed","output":[{"type":"function_call"}]}"#
    ));
    assert!(!empty_reply(
        br#"{"choices":[{"message":{"reasoning":"wait"},"finish_reason":"stop"}]}"#
    ));
    assert!(!empty_reply(
        br#"{"choices":[{"message":{"content":" "},"finish_reason":"stop"}]}"#
    ));
    assert!(!empty_reply(
        br#"{"choices":[{"message":{"content":[]},"finish_reason":"stop"}]}"#
    ));
    let padded =
        serde_json::json!({"a":"a".repeat(66000),"error":{"message":"rate limit"}}).to_string();
    assert_eq!(one(200, &padded).status, 429);
    assert_eq!(text_status("prompt too long (HTTP 500)"), None);
    assert_eq!(text_status("上游错误（HTTP 503）"), Some(503));
}
#[test]
fn policy_events() {
    for body in [
        r#"data: {"candidates":[{"content":{"parts":[{"thought":true,"text":"thinking"}]},"finishReason":"SAFETY"}]}"#,
        "event: message_delta\r\ndata: {\"delta\":{\"stop_reason\":\"refusal\"}}\r\n\r\n",
        r#"{"choices":[{"finish_reason":"content_filter"}]}"#,
        r#"{"promptFeedback":{"blockReason":"SAFETY"}}"#,
        r#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"content_filter"}}}"#,
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\"}}\n\n",
    ] {
        let d = one(200, body);
        assert_eq!(d.reason, Reason::Refused);
        assert!(d.message.starts_with("safety filter:"));
        assert!(d.rest.is_none())
    }
}
#[test]
fn safe_explanations() {
    for s in [
        "Authorization: Bearer hidden",
        "X-Client-Secret: hidden",
        "/local/hidden/info",
        r"X:\private\hidden",
        "api_key=hidden",
        "access_token: hidden",
        "X-Request-State:hidden",
        "<html><title>api&#95;key=hidden</title></html>",
        "<body><script>hidden()</script>Request blocked</body>",
    ] {
        let body = serde_json::json!({"error":{"message":s}}).to_string();
        let d = one(503, &body);
        assert!(!format!("{d:?}").contains("hidden"), "{s}");
        assert!(!format!("{:?}", one(503, s)).contains("hidden"), "{s}");
    }
    assert!(one(503, "").message.contains("refused with no details"));
    assert!(
        one(503, "reset at 2026-10-01 01:00:00 UTC-08:00.")
            .message
            .contains("UTC-08:00")
    );
    assert_eq!(
        one(502, "<!DOCTYPE html><title>Proxy &amp; firewall</title>").message,
        "Bad Gateway: a web page, not an API reply: “Proxy & firewall”"
    );
    assert_eq!(
        one(400, r#"{"error":{"message":"输入有误"}}"#).message,
        "输入有误"
    );
}
#[test]
fn retry_facts() {
    let verify = one(
        403,
        r#"{"error":{"message":"verify","details":[{"reason":"VALIDATION_REQUIRED","metadata":{"validationUrl":"https://accounts.google.com/verify"}}]}}"#,
    );
    assert!(
        verify
            .message
            .contains("open https://accounts.google.com/verify in a browser")
    );
    assert_eq!(verify.reason, Reason::Verify);
    let mut table = RestTable::default();
    table.record(verify.rest.unwrap(), now());
    assert!(table.held(target(), now() + secs(59)).is_some());
    assert!(table.held(target(), now() + secs(60)).is_none());
    let busy = one(429, "too many requests");
    assert!(busy.retryable);
    assert_eq!(busy.passing, Some(secs(1)));
    let wall = one(429, r#"{"error":{"code":"user_model_rate_limited"}}"#);
    assert!(wall.walled);
    assert_eq!(wall.passing, None);
    assert_eq!(
        one(500, "failed 123456").plain,
        one(500, "failed 345678").plain
    );
    assert!(!one(400, "input is too long").retryable);
    let mut h = HeaderMap::new();
    h.insert("x-magpie-provider", "sample".parse().unwrap());
    let input = Reply {
        status: 429,
        headers: &h,
        body: b"resets in 2 hours",
        now: now(),
    };
    let kept = moepie_core::outage::retry_headers(Vendor::Other, &input, false);
    assert_eq!(kept["retry-after"], "7200");
    assert_eq!(kept["x-magpie-answered-there"], "sample");
    assert!(
        !moepie_core::outage::retry_headers(Vendor::Other, &input, true)
            .contains_key("x-magpie-answered-there")
    );
}
#[test]
fn quota_and_credit() {
    use moepie_core::allowance::{Allowance, Limit};
    let a = Allowance {
        limits: vec![Limit {
            credits: true,
            used: 99.,
            resets: Some(now() + secs(3600)),
            ..Limit::default()
        }],
        ..Allowance::default()
    };
    let codex = Target {
        agent: "codex",
        vendor: Vendor::Codex,
        ..target()
    };
    let read = |spend_credits, ordered_or_drain| {
        classify(
            codex,
            Reply {
                status: 429,
                headers: &HeaderMap::new(),
                body: b"quota reached",
                now: now(),
            },
            &Options {
                allowance: Some(&a),
                spend_credits,
                ordered_or_drain,
                ..Default::default()
            },
            &RestTable::default(),
        )
        .unwrap()
    };
    let credit = read(true, false);
    assert!(credit.credits_again);
    assert_eq!(credit.rest.unwrap().by, By::Credits);
    let window = read(false, false);
    assert!(!window.credits_again);
    assert_eq!(window.rest.unwrap().by, By::Window);
    assert_eq!(read(false, true).rest.unwrap().by, By::Quota);
    let mut table = RestTable::default();
    let mut at = now();
    let copilot = Target {
        vendor: Vendor::Copilot,
        agent: "copilot",
        ..target()
    };
    for n in [15, 60, 240, 720, 1440, 1440] {
        let r = decide(copilot, 402, "payment required", at, &table)
            .rest
            .unwrap();
        assert_eq!(r.until, at + secs(n * 60));
        table.record(r.clone(), at);
        at = r.until;
    }
    table.success(copilot, at);
    for minutes in [30, 120, 480, 1440, 4320, 10080, 10080] {
        let r = decide(target(), 402, "out of credit", at, &table)
            .rest
            .unwrap();
        assert_eq!(r.until, at + secs(minutes * 60));
        table.record(r.clone(), at);
        at = r.until;
    }
    let q = one(429, "weekly quota exceeded").rest.unwrap();
    assert_eq!(q.until, now() + secs(900));
    assert_eq!(q.asks_at(now()), now());
    assert!(!q.vendor_time);
    let r = one(429, "weekly quota resets in 3 hours").rest.unwrap();
    assert!(r.vendor_timed());
    assert_eq!(r.until, now() + secs(10800));
}
#[test]
fn rate_and_overload() {
    for (code, s, n) in [(429, "rate limit", 60), (529, "overloaded", 30)] {
        let mut table = RestTable::default();
        let mut at = now();
        for delay in [n, n * 2, n * 4] {
            let r = decide(target(), code, s, at, &table).rest.unwrap();
            assert_eq!(r.until, at + secs(delay));
            table.record(r.clone(), at);
            let same = decide(target(), code, s, at, &table).rest.unwrap();
            assert_eq!(same.failures, r.failures);
            at = r.until;
        }
        let fresh = decide(target(), code, s, at + secs(1800), &table)
            .rest
            .unwrap();
        assert_eq!(fresh.failures, 1);
    }
}
#[test]
fn failure_runs() {
    let mut table = RestTable::default();
    let at = now();
    let t = target();
    let o = Options::default();
    assert!(table.slow_start(t, at, &o).is_none());
    let r = table.slow_start(t, at, &o).unwrap();
    assert_eq!(r.until, at + secs(60));
    table.success(t, at);
    assert!(table.slow_start(t, at, &o).is_none());
    assert!(table.answered_lately(t.key, at));
    assert!(!table.answered_lately(t.key, at + secs(300)));
    let r = decide(t, 503, "down", at, &table).rest.unwrap();
    table.record(r.clone(), at);
    table.undo(&r);
    assert!(table.active(t, at).is_none());
    assert_eq!(decide(t, 503, "down", at, &table).rest.unwrap().failures, 1);
}
#[test]
fn rest_lifecycle() {
    let t = Target {
        agent: "claude",
        user: "Example",
        ..target()
    };
    let mut table = RestTable::default();
    let at = now();
    let put = |table: &mut RestTable, s| {
        let r = decide(t, 429, s, at, table).rest.unwrap();
        table.record(r, at)
    };
    put(&mut table, "quota exceeded");
    assert_eq!(one(429, "quota resets in 4 minutes").reason, Reason::Rate);
    put(&mut table, "quota resets in 5 minutes");
    assert_eq!(table.active(t, at).unwrap().until, at + secs(300));
    table.renewed(t.agent, "example", false, at);
    assert!(table.active(t, at).is_some());
    table.renewed(t.agent, "example", true, at);
    assert!(table.active(t, at).is_none());
    put(&mut table, "quota exceeded");
    table.narrow(t, at + secs(900));
    assert!(table.get(t.key, at).is_none());
    assert_eq!(table.lift_all(t.key, at), 1);
    assert!(table.active(t, at).is_none());
}
#[test]
fn durable_rests() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let file = dir.join("rests.json");
    let mut table = RestTable::default();
    let at = now();
    std::fs::write(&file, b"{").unwrap();
    table.load(dir, |_| true, at).unwrap();
    save(&mut table, dir, at);
    assert_eq!(std::fs::read(&file).unwrap(), b"{");
    let google = Target {
        key: "g",
        agent: "gemini",
        vendor: Vendor::Gemini,
        ..target()
    };
    for (t, status, s) in [
        (target(), 402, "out of credit"),
        (
            google,
            403,
            "disabled in this account for violation of Terms of Service",
        ),
        (
            Target {
                key: "temp",
                ..target()
            },
            429,
            "rate limit",
        ),
    ] {
        table.record(decide(t, status, s, at, &table).rest.unwrap(), at)
    }
    save(&mut table, dir, at);
    assert!(!table.needs_save());
    let mut loaded = RestTable::default();
    loaded.load(dir, |_| true, at).unwrap();
    assert!(loaded.get("temp", at).is_none());
    assert_eq!(loaded.get("g", at).unwrap().by, By::Disabled);
    assert_eq!(
        decide(target(), 402, "out of credit", at + secs(1800), &loaded)
            .rest
            .unwrap()
            .failures,
        2
    );
    let mut removed = RestTable::default();
    removed.load(dir, |_| false, at).unwrap();
    assert!(removed.active(target(), at).is_none());
    assert!(removed.active(google, at).is_some());
    let mut back = RestTable::default();
    let then = at - secs(86400 * 40);
    back.load(dir, |_| true, then).unwrap();
    assert_eq!(back.get("g", then).unwrap().until, then + secs(86400 * 30));
    assert_eq!(
        back.active(target(), then).unwrap().until,
        then + secs(86400 * 7)
    );
    loaded.success(target(), at);
    save(&mut loaded, dir, at);
    assert!(
        !std::fs::read_to_string(file)
            .unwrap()
            .contains(target().key)
    );
}
#[test]
fn probe_timing() {
    let t = Target {
        list_probe: true,
        ..target()
    };
    let mut table = RestTable::default();
    let at = now();
    let first = decide(t, 503, "down", at, &table).rest.unwrap();
    assert!(first.probe.is_none());
    table.record(first.clone(), at);
    let r = decide(t, 503, "down", first.until, &table).rest.unwrap();
    let due = first.until + secs(60);
    assert_eq!(r.probe, Some(due));
    table.record(r.clone(), first.until);
    assert!(table.due(due - secs(1)).is_empty());
    assert_eq!(table.due(due).len(), 1);
    assert!(table.due(due).is_empty());
    assert!(!table.probed(t.key, first.until, true, due));
    assert!(table.probed(t.key, r.until, true, due));
    assert!(table.active(t, due).is_none());
    assert!(
        decide(t, 503, "down", due, &table)
            .rest
            .unwrap()
            .probe
            .is_none()
    );
}
#[test]
fn served_history() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = Served::default();
    let t = now();
    let id = Served::id("sample", "Alias", "");
    assert_eq!(id, "sample@alias");
    assert!(s.note(&id, t, t));
    assert!(!s.note(&id, t - secs(60), t));
    assert_eq!(s.due(), Some(t + secs(2)));
    persistence::flush(&mut RestTable::default(), &mut s, tmp.path(), t);
    assert!(s.due().is_none());
    let mut reloaded = Served::default();
    reloaded.load(tmp.path(), t).unwrap();
    assert_eq!(reloaded.latest("sample", t), Some(t));
    assert_eq!(reloaded.last(&id, t + secs(31 * 86400)), None);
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
fn rejected_window_survives_translation() {
    let t = now();
    for (status, kept) in [("rejected", Some(secs(600))), ("allowed_warning", None)] {
        let mut h = HeaderMap::new();
        h.insert(
            "anthropic-ratelimit-unified-5h-reset",
            (t.as_second() + 600).into(),
        );
        h.insert(
            "anthropic-ratelimit-unified-5h-status",
            status.parse().unwrap(),
        );
        let reply = Reply {
            status: 429,
            headers: &h,
            body: b"rate limited",
            now: t,
        };
        assert_eq!(retry_after(&h, t), kept);
        let marked = moepie_core::outage::retry_headers(Vendor::Claude, &reply, false);
        assert_eq!(retry_after(&marked, t), kept, "{status}");
        // The client gets what 0.1.17 sent it.
        let outward = moepie_core::outage::retry_headers(Vendor::Claude, &reply, true);
        assert!(outward.contains_key("anthropic-ratelimit-unified-5h-reset"));
        assert!(!outward.contains_key("anthropic-ratelimit-unified-5h-status"));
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
        assert_eq!(resets_at(s.as_bytes(), t), Some(secs(n)), "{s}");
    }
    for s in [
        "Your limit will reset at 2026-01-01 08:01",
        "您的限额将在2026-01-01 08:01:00重置",
    ] {
        for vendor in [Vendor::Zhipu, Vendor::Other, Vendor::Remote] {
            assert_eq!(resets_at(s.as_bytes(), t), Some(secs(60)));
            let d = decide(
                Target { vendor, ..target() },
                429,
                s,
                t,
                &RestTable::default(),
            );
            assert!(d.vendor_said_when, "{vendor:?}");
            let r = d.rest.unwrap();
            assert_eq!((r.by, r.until), (By::Resets, t + secs(60)), "{vendor:?}");
            let reply = Reply {
                status: 429,
                headers: &HeaderMap::new(),
                body: s.as_bytes(),
                now: t,
            };
            let kept = moepie_core::outage::retry_headers(vendor, &reply, true);
            assert_eq!(kept["retry-after"], "60");
            assert_eq!(kept["x-magpie-resets-at"], "1767225660");
        }
    }
    for s in [
        "Your limit will reset at 2026-01-01 08:01Z",
        "resets at 2026-1-31 08:01:00 UTC+8.",
        "resets at 2026-1-1 08:01:00 UTC+15.",
        "resets in 8 days",
        "Your limit will reset at 2026-01-01 24:01",
    ] {
        assert_eq!(resets_at(s.as_bytes(), t), None, "{s}");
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

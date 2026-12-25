use super::*;
use moepie_core::allowance::{Allowance, Limit};

fn with(t: Target<'_>, status: u16, body: &str, o: &Options<'_>) -> Decision {
    classify(
        t,
        Reply {
            status,
            body: body.as_bytes(),
            headers: &HeaderMap::new(),
            now: now(),
        },
        o,
        &RestTable::default(),
    )
    .unwrap()
}

#[test]
fn refusal_words() {
    use Reason::*;
    for (status, body, reason, retryable) in [
        // A plugin ended the turn on purpose. Nobody rests.
        (
            502,
            "a tool call, written as text, was cut short; try again",
            Cut,
            true,
        ),
        (
            502,
            "the model's native tool call has no name; it is not sent on as a tool",
            Cut,
            true,
        ),
        (502, "tool call has no name", Other, true),
        // A pool behind the relay names the model it could not serve.
        (
            503,
            r#"{"error":{"message":"auth_unavailable: no auth available (providers=codex, model=beta; last upstream error: model_not_found: The 'beta' model is not supported)"}}"#,
            Unserved,
            true,
        ),
        (
            503,
            "no auth available (providers=codex; last upstream error: usage_limit_reached: The usage limit has been reached)",
            Quota,
            true,
        ),
        (
            503,
            "no auth available (providers=codex, model=beta)",
            Other,
            true,
        ),
        (
            503,
            "model beta not supported right now, upstream down",
            Other,
            true,
        ),
        (
            404,
            r#"{"type":"error","error":{"type":"not_found_error","message":"model: beta"}}"#,
            Unserved,
            true,
        ),
        (400, "无法识别的模型 beta", Unserved, true),
        (400, "has no provider supported", Unserved, true),
        (400, "Upstream request failed", Shape, true),
        (400, "beta is not a chat model", Shape, true),
        (400, "unsupported custom tool", Shape, false),
        (400, "tool type 'custom' is not supported", Shape, false),
        (400, "the tool is bad", Other, false),
        (400, "您的可用积分已不足，请通过「充值」补充", Credit, true),
        (
            429,
            r#"{"error":{"data":{"code":14018,"msg":"Credits exhausted. Please purchase add-on packs"}}}"#,
            Credit,
            true,
        ),
        (
            429,
            "Rate limit reached for requests; credits are not affected",
            Rate,
            true,
        ),
        (429, "api key 7天限额已用完", Quota, true),
        (429, "API key 额度已用完", Quota, true),
        (429, "所有账号繁忙，请稍后重试", Rate, true),
        (413, "Request Entity Too Large", Other, false),
        (
            402,
            "You've reached your weekly standard usage limit (resets in 0h 19min). Switch to Droid Core",
            Quota,
            true,
        ),
    ] {
        let d = one(status, body);
        assert_eq!(d.reason, reason, "{body}");
        assert_eq!(d.retryable, retryable, "{body}");
        assert_eq!(
            d.rest.is_some(),
            !matches!(reason, Cut | Shape) && status != 413 && (retryable || reason != Other),
            "{body}"
        );
    }
}

#[test]
fn refusal_details() {
    for (details, note) in [
        (
            serde_json::json!({"category":" cyber ","explanation":"too\n risky"}),
            "safety filter: refusal (category cyber: too risky)",
        ),
        (
            serde_json::json!({"category":null,"explanation":""}),
            "safety filter: refusal",
        ),
    ] {
        let body = serde_json::json!({"content":[],"stop_reason":"refusal","stop_details":details})
            .to_string();
        assert_eq!(one(200, &body).message, note);
    }
    let body = serde_json::json!({"content":[],"stop_reason":"refusal","stop_details":{"explanation":"题".repeat(201)}});
    assert_eq!(
        one(200, &body.to_string()).message,
        format!("safety filter: refusal ({}…)", "题".repeat(200))
    );
    let spoke =
        serde_json::json!({"content":[{"type":"text","text":"no"}],"stop_reason":"refusal"})
            .to_string();
    let h = HeaderMap::new();
    let reply = Reply {
        status: 200,
        body: spoke.as_bytes(),
        headers: &h,
        now: now(),
    };
    assert!(classify(target(), reply, &Options::default(), &RestTable::default()).is_none());
}

#[test]
fn rest_caps() {
    for (cap, status, body, minutes) in [
        (
            240,
            429,
            "too many requests",
            &[1, 2, 4, 8, 16, 32, 64, 128, 240, 240][..],
        ),
        (3, 429, "too many requests", &[1, 2, 3, 3]),
        (0, 429, "too many requests", &[1, 2, 4, 8, 16, 30, 30]),
        (120, 502, "down", &[1, 2, 4, 8, 16, 32, 64, 120]),
        (0, 502, "down", &[1, 2, 4, 8, 10, 10]),
    ] {
        let o = Options {
            rest_cap: Some(secs(cap * 60)),
            ..Default::default()
        };
        let mut table = RestTable::default();
        let mut at = now();
        for n in minutes {
            let reply = Reply {
                status,
                body: body.as_bytes(),
                headers: &HeaderMap::new(),
                now: at,
            };
            let r = classify(target(), reply, &o, &table).unwrap().rest.unwrap();
            assert_eq!(r.until, at + secs(n * 60), "{status} capped at {cap}");
            table.record(r.clone(), at);
            at = r.until;
        }
    }
}

#[test]
fn pools_and_free_models() {
    let month = now() + secs(17 * 86400);
    let window = |used, credits, model: &str| Limit {
        used,
        credits,
        model: model.into(),
        resets: Some(month),
        ..Default::default()
    };
    let read = |t, limits: Vec<Limit>| {
        let a = Allowance {
            limits,
            ..Default::default()
        };
        let o = Options {
            allowance: Some(&a),
            ..Default::default()
        };
        with(t, 429, "You've reached your usage limit", &o)
            .rest
            .unwrap()
    };
    // A key still paying from its booster is not out for the month.
    let r = read(target(), vec![window(98.85, true, "")]);
    assert_eq!((r.by, r.until), (By::Quota, now() + secs(900)));
    let r = read(target(), vec![window(98.85, false, "")]);
    assert_eq!((r.by, r.until), (By::Window, now() + secs(8 * 86400)));
    // One pool used up leaves the account's other models in.
    let account = Target {
        agent: "factory",
        user: "fixture",
        ..target()
    };
    let both = |all| vec![window(100., false, "alpha"), window(all, false, "")];
    assert_eq!(read(account, both(1.)).scope(), Scope::Model);
    assert_eq!(read(account, both(100.)).scope(), Scope::Account);
    let free = Target {
        paid_beside_free: true,
        ..target()
    };
    for body in ["credits exhausted", "quota exceeded"] {
        assert_eq!(one(429, body).class, FailureClass::Account);
        let d = with(free, 429, body, &Options::default());
        assert_eq!(d.class, FailureClass::Model);
    }
    let own = Target {
        own_free: true,
        ..target()
    };
    for t in [free, own] {
        let d = with(t, 429, "too many requests", &Options::default());
        assert_eq!(d.class == FailureClass::Model, t.own_free);
    }
}

#[test]
fn notes_for_the_caller() {
    for (body, late) in [
        ("down", true),
        ("prompt is too long", false),
        ("illegal api invocation", false),
        ("response protection is unavailable", false),
        (
            "an empty reply (the model answered nothing; try again)",
            false,
        ),
    ] {
        assert_eq!(one(502, body).late_rests, late, "{body}");
    }
    let google = one(400, "User location is not supported for the API use.");
    assert!(google.message.contains("Google doesn't serve alpha"));
    let other = one(403, "Country, region, or territory not supported");
    assert!(other.message.contains("the vendor doesn't serve alpha"));
    assert!(google.rest.is_none() && other.rest.is_none());
    // ZCode's own words read as a firewall page, which the hint explains better.
    let hint = "ZCode's risk control blocked this account for unusual activity (code 3012); it rests, and the group's other providers are used. If the ZCode app fails on this account too, only ZCode support can lift the block";
    let d = one(405, &format!("your request has been blocked — {hint}"));
    assert_eq!(d.reason, Reason::Restricted);
    assert!(d.message.contains(&hint[..60]) && !d.message.contains("another network"));
    let page = one(405, "your request has been blocked");
    assert!(page.retryable && page.message.contains("switch to another network"));
}

#[test]
fn shorter_rest_waits() {
    let mut table = RestTable::default();
    let t = target();
    let long = one(402, "out of credit").rest.unwrap();
    table.record(long.clone(), now());
    table.record(one(429, "too many requests").rest.unwrap(), now());
    let kept = table.active(t, now()).unwrap();
    assert_eq!((kept.reason, kept.until), (Reason::Credit, long.until));
}

#[test]
fn files_from_the_last_release() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    for (name, text) in [
        (
            "rests.json",
            include_str!("../../../fixtures/outage-0.1.17/rests.json"),
        ),
        (
            "served.json",
            include_str!("../../../fixtures/outage-0.1.17/served.json"),
        ),
    ] {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let until: Timestamp = "2027-01-01T02:00:00.123456789Z".parse().unwrap();
    let before = until - secs(60);
    let google = "antigravity@someone@example.invalid";
    let mut table = RestTable::default();
    table
        .load(dir, |key| key == "fixture#sample", before)
        .unwrap();
    let r = table.get("fixture#sample", before).unwrap().clone();
    assert_eq!(
        (r.until, r.by, r.failures, r.status),
        (until, By::Credit, 3, 402)
    );
    assert!(r.first && r.ask_at == Some(before));
    assert_eq!(r.message.chars().count(), 301);
    let held = table.get(google, before).unwrap().clone();
    assert_eq!(held.until, until + secs(86400));
    assert_eq!((held.reason, held.by), (Reason::Restricted, By::Disabled));
    assert_eq!(held.agent, "antigravity");
    assert_eq!(held.user, "someone@example.invalid");
    assert!(held.message.ends_with("Please submit an appeal."));
    // The next refusal climbs on from the rung the old version reached.
    let t = Target {
        key: "fixture#sample",
        ..target()
    };
    let next = decide(t, 402, "out of credit", until, &table).rest.unwrap();
    assert_eq!((next.failures, next.until), (4, until + secs(86400)));
    table.record(next.clone(), until);
    table.save(dir, until).unwrap();
    let mut again = RestTable::default();
    again.load(dir, |_| true, until).unwrap();
    assert_eq!(again.get(t.key, until).unwrap().until, next.until);
    let kept = again.get(google, until).unwrap();
    assert_eq!((kept.until, &kept.message), (held.until, &held.message));

    let mut served = Served::default();
    served.load(dir, until).unwrap();
    assert_eq!(served.latest("fixture", until), Some(until - secs(7200)));
}

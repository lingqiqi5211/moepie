//! What the gateway owner keeps between requests.
use super::*;

const LISTED: Target<'static> = Target {
    key: "sample#id",
    allowance_id: "",
    model: "alpha",
    vendor: Vendor::Other,
    agent: "",
    user: "",
    plugin: false,
    list_probe: true,
    paid_beside_free: false,
    own_free: false,
};

/// Fail twice, so the second rest is long enough to be probed.
fn probed_rest(table: &mut RestTable, at: Timestamp) -> Rest {
    let first = decide(LISTED, 503, "down", at, table).rest.unwrap();
    table.record(first.clone(), at);
    let r = decide(LISTED, 503, "down", first.until, table)
        .rest
        .unwrap();
    table.record(r.clone(), first.until);
    r
}

#[test]
fn retained_probe_uses_live_agent_and_stops_at_the_exact_deadline() {
    let at = now();
    let mut rest = one(503, "down").rest.unwrap();
    rest.first = false;
    rest.until = at + secs(60);
    rest.ask_at = Some(at + secs(15));
    rest.agent = "copilot".into();
    rest.message = "quota".into();
    for (agent, status, by, reason, delayed) in [
        ("", 429, By::Quota, Reason::Quota, true),
        ("", 402, By::Credit, Reason::Credit, true),
        ("", 403, By::Quota, Reason::Quota, false),
        ("", 429, By::Backoff, Reason::Rate, false),
        ("copilot", 402, By::Backoff, Reason::Quota, true),
        ("copilot", 429, By::Window, Reason::Quota, false),
        ("gemini", 429, By::Window, Reason::Quota, true),
        ("antigravity", 429, By::Window, Reason::Credit, true),
        ("gemini", 429, By::Quota, Reason::Quota, false),
        ("antigravity", 429, By::Backoff, Reason::Credit, false),
        ("other", 402, By::Window, Reason::Quota, false),
        ("other", 429, By::RetryAfter, Reason::Rate, true),
        ("other", 503, By::Overloaded, Reason::Overloaded, true),
        ("other", 503, By::Backoff, Reason::Other, false),
    ] {
        rest.status = status;
        rest.by = by;
        rest.reason = reason;
        assert_eq!(rest.delays_probe(agent, at), delayed, "{agent} {rest:?}");
        assert!(!rest.delays_probe(agent, at + secs(15)));
        rest.first = true;
        assert!(!rest.delays_probe(agent, at));
        rest.first = false;
        rest.remote = true;
        assert!(!rest.delays_probe(agent, at));
        rest.remote = false;
    }
    rest.status = 429;
    rest.reason = Reason::Quota;
    rest.by = By::Window;
    rest.message.clear();
    assert!(!rest.delays_probe("gemini", at));
    rest.by = By::Resets;
    assert!(rest.delays_probe("gemini", at));
}

#[test]
fn failed_probe_steps() {
    let mut table = RestTable::default();
    let mut at = now();
    for _ in 0..4 {
        let r = decide(LISTED, 503, "down", at, &table).rest.unwrap();
        table.record(r.clone(), at);
        at = r.until;
    }
    // Rests of 1, 2, 4 and 8 minutes. The fifth lasts ten.
    let r = decide(LISTED, 503, "down", at, &table).rest.unwrap();
    assert_eq!(r.until, at + secs(600));
    table.record(r.clone(), at);
    for minute in [1, 3, 8] {
        let due = at + secs(minute * 60);
        assert!(table.due(due - secs(1)).is_empty(), "{minute}");
        assert_eq!(
            table.due(due),
            [(LISTED.key.to_string(), r.until)],
            "{minute}"
        );
        assert!(!table.probed(LISTED.key, r.until, false, due));
        assert_eq!(table.active(LISTED, due).unwrap().until, r.until);
    }
    // The next step is past the end of the rest.
    assert!(table.due(r.until - secs(1)).is_empty());
}

#[test]
fn only_an_outage_spends_the_probe() {
    let mut table = RestTable::default();
    let r = probed_rest(&mut table, now());
    let at = r.probe.unwrap();
    table.due(at);
    assert!(table.probed(LISTED.key, r.until, true, at));
    // A rate limit proves the key is connected, so the next outage is probed.
    let limited = decide(LISTED, 429, "too many requests", at + secs(10), &table);
    table.record(limited.rest.unwrap(), at + secs(10));
    let later = at + secs(3600);
    let r = decide(LISTED, 503, "down", later, &table).rest.unwrap();
    assert_eq!((r.failures, r.probe), (3, Some(later + secs(60))));

    // Another outage soon after the list answered does spend it, until the
    // key answers a request.
    let mut table = RestTable::default();
    let r = probed_rest(&mut table, now());
    table.due(at);
    assert!(table.probed(LISTED.key, r.until, true, at));
    let again = decide(LISTED, 503, "down", at, &table).rest.unwrap();
    assert_eq!((again.failures, again.probe), (3, None));
    table.record(again.clone(), at);
    let next = decide(LISTED, 503, "down", later, &table).rest.unwrap();
    assert_eq!((next.failures, next.probe), (4, None));
    table.success(LISTED, later);
    let r = probed_rest(&mut table, later);
    assert_eq!(r.probe, Some(later + secs(120)));
}

#[test]
fn expired_misses_do_not_block_a_new_probe() {
    let mut table = RestTable::default();
    let r = probed_rest(&mut table, now());
    let at = r.probe.unwrap();
    table.due(at);
    assert!(table.probed(LISTED.key, r.until, true, at));
    let again = decide(LISTED, 503, "down", at, &table).rest.unwrap();
    assert_eq!(again.probe, None);
    table.record(again, at);
    // Refresh the failure count without spending another probe.
    let later = at + secs(3600);
    table.record(
        decide(target(), 503, "down", later, &table).rest.unwrap(),
        later,
    );
    let last = at + secs(35 * 86400);
    let next = |at| decide(LISTED, 503, "down", at, &table).rest.unwrap().probe;
    assert_eq!(next(last), None);
    let expired = last + Duration::from_nanos(1);
    assert_eq!(next(expired), Some(expired + secs(60)));
}

#[test]
fn successful_probe_reuses_a_slot_as_it_expires() {
    let mut table = RestTable::default();
    let mut r = one(503, "down").rest.unwrap();
    let at = now() + secs(60);
    r.probe = Some(at);
    r.until = at + secs(60);
    for i in 0..4096 {
        r.key = format!("p{i}");
        table.record(r.clone(), at - secs(60));
    }
    let due = table.due(at);
    assert_eq!(due.len(), 4096);
    for (key, until) in due {
        assert!(table.probed(&key, until, true, at));
    }
    // The cloned rests share the template's first failure count.
    let expires = at + secs(1800);
    let start = expires - secs(60);
    let fresh = decide(LISTED, 503, "down", start, &table).rest.unwrap();
    table.record(fresh.clone(), start);
    assert_eq!(fresh.probe, Some(expires));
    assert_eq!(table.size(), 4096 * 2 + 3);
    table.due(expires);
    assert!(table.probed(LISTED.key, fresh.until, true, expires));
    let again = decide(LISTED, 503, "down", expires, &table).rest.unwrap();
    assert_eq!((again.failures, again.probe), (3, None));
    assert_eq!(table.size(), 4096 + 3);
    let later = expires + secs(1800);
    assert_eq!(
        decide(LISTED, 503, "down", later, &table)
            .rest
            .unwrap()
            .probe,
        Some(later + secs(60))
    );
}

#[test]
fn held_and_lifted() {
    let t = target();
    let at = now();
    let mut table = RestTable::default();
    let words = "WorkBuddy restricted this account for unusual activity; it stays out until WorkBuddy lifts that, which an appeal (Submit feedback in WorkBuddy) asks for";
    let d = decide(t, 403, words, at, &table);
    assert_eq!(d.reason, Reason::Restricted);
    let r = d.rest.unwrap();
    table.record(r.clone(), at);
    let (status, said) = table.held(t, r.until - secs(1)).unwrap();
    assert_eq!((status, said), (403, r.message.as_str()));
    assert!(table.held(t, r.until).is_none());
    assert!(table.lift(t.key, at + secs(5)));
    assert!(table.held(t, at + secs(5)).is_none());
    assert!(!table.lift(t.key, at + secs(6)));
    assert_eq!(table.lifted().get(t.key), Some(&(at + secs(6))));
    table.lift("other", at + secs(36 * 86400));
    assert_eq!(table.lifted().get(t.key), None);

    // Only an overload is forgotten, with its ladder.
    let busy = decide(t, 529, "overloaded", at, &table).rest.unwrap();
    table.record(busy.clone(), at);
    table.forget_overload(t, at);
    assert!(table.active(t, at).is_none());
    let next = decide(t, 529, "overloaded", busy.until, &table)
        .rest
        .unwrap();
    assert_eq!(next.failures, 1);
    table.record(one(429, "too many requests").rest.unwrap(), at);
    table.forget_overload(t, at);
    assert_eq!(table.active(t, at).unwrap().reason, Reason::Rate);
}

#[test]
fn slow_starts_climb() {
    let mut table = RestTable::default();
    let t = target();
    let o = Options::default();
    let mut at = now();
    assert!(table.slow_start(t, at, &o).is_none());
    for (n, by, minutes) in [
        (2, By::Cooldown, 1),
        (3, By::Backoff, 2),
        (4, By::Backoff, 4),
    ] {
        let r = table.slow_start(t, at, &o).unwrap();
        assert_eq!((r.failures, r.by), (n, by));
        assert_eq!((r.reason, r.scope()), (Reason::Slow, Scope::Model));
        assert_eq!(r.until, at + secs(minutes * 60));
        // A slow start during the rest leaves the count alone.
        assert_eq!(table.slow_start(t, at, &o).unwrap().failures, n);
        at = r.until;
    }
    assert!(table.slow_start(t, at + secs(1800), &o).is_none());
    let off = Options {
        no_fail_rest: true,
        ..Default::default()
    };
    assert!(table.slow_start(t, at + secs(1800), &off).is_none());
}

#[test]
fn retry_after_caps() {
    let t = now();
    for (value, cap, shown) in [
        ("Thu, 01 Jan 2026 00:10:00 GMT", 60, "60"),
        ("90", 60, "60"),
        ("30", 60, "30"),
        ("0", 60, "0"),
        ("90", 0, "90"),
        (
            "Thu, 01 Jan 2026 00:00:30 GMT",
            60,
            "Thu, 01 Jan 2026 00:00:30 GMT",
        ),
    ] {
        let mut h = HeaderMap::new();
        h.insert("retry-after", value.parse().unwrap());
        cap_retry_after(&mut h, cap, t);
        assert_eq!(h["retry-after"], shown, "{value} capped at {cap}");
    }
    let mut h = HeaderMap::new();
    h.insert("retry-after-ms", "500".parse().unwrap());
    cap_retry_after(&mut h, 1, t);
    assert_eq!(h["retry-after-ms"], "500");
    assert!(!h.contains_key("retry-after"));
}

#[test]
fn unknown_models_do_not_pile_up() {
    let mut table = RestTable::default();
    let credit = one(402, "out of credit").rest.unwrap();
    table.record(credit.clone(), now());
    let mut at = now();
    for n in 0..20_000 {
        let model = format!("unknown-{n}");
        let t = Target {
            key: "provider",
            model: &model,
            ..target()
        };
        at = now() + Duration::from_millis(n);
        let r = decide(t, 404, "model not found", at, &table).rest.unwrap();
        assert_eq!((r.failures, r.scope()), (1, Scope::Model));
        table.record(r, at);
        table.slow_start(t, at, &Options::default());
        // One entry, one failure count and one slow run each.
        assert!(table.size() <= 3 * 4096 + 1, "{}", table.size());
    }
    // All slots are still active. New names cannot take one away.
    let model = Target {
        key: "provider",
        model: "unknown-0",
        ..target()
    };
    assert!(table.get("provider/unknown-19999", at).is_none());
    let r = table.active(model, at).unwrap().clone();
    assert_eq!(table.active(target(), at).unwrap().until, credit.until);
    // Its next failure climbs on, and a month of silence forgets it.
    let next = decide(model, 404, "model not found", r.until, &table);
    assert_eq!(next.rest.unwrap().failures, 2);
    let later = at + secs(36 * 86400);
    table.success(target(), later);
    assert_eq!(table.size(), 1);
}

#[test]
fn undone_failures_leave_nothing() {
    let mut table = RestTable::default();
    let (t, at) = (target(), now());
    let first = decide(t, 503, "down", at, &table).rest.unwrap();
    table.record(first.clone(), at);
    let second = decide(t, 503, "down", first.until, &table).rest.unwrap();
    table.record(second.clone(), first.until);
    table.undo(&second);
    let again = decide(t, 503, "down", first.until, &table).rest.unwrap();
    assert_eq!(again.failures, 2);
    table.undo(&first);
    assert_eq!(table.size(), 0);
}

#[test]
fn served_normalizes_subscriptions_and_expires_after_thirty_days() {
    let t = now();
    let mut served = Served::default();
    let id = Served::id("p", " North@Example.org \t", "");
    assert_eq!(id, "p@north@example.org");
    assert_eq!(Served::id("p", "  ", "caseID"), "p#caseID");
    served.note(&id, t, t);
    let limit = t + secs(30 * 86400);
    assert_eq!(served.last(&id, limit), Some(t));
    assert_eq!(served.last(&id, limit + Duration::from_nanos(1)), None);
}

#[test]
fn served_batches() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let t = now();
    let old = t - secs(31 * 86400);
    std::fs::write(
        dir.join("served.json"),
        serde_json::json!({"other@b":(t - secs(9)).to_string(),"p@a":(t + secs(9)).to_string(),"p@gone":old.to_string()})
            .to_string(),
    )
    .unwrap();
    let mut s = Served::default();
    // Report a change of the account in use, not every reply.
    assert!(s.note("p@a", t, t));
    assert!(!s.note("p@a", t, t));
    assert!(s.note("p@b", t, t));
    assert!(s.note("p@a", t, t));
    assert!(!s.note("p@b", t - secs(1), t));
    assert!(s.note("q", old, t));
    assert_eq!(s.due(), Some(t + secs(2)));
    persistence::flush(&mut RestTable::default(), &mut s, dir, t);
    assert_eq!(s.due(), None);
    let mut loaded = Served::default();
    loaded.load(dir, t).unwrap();
    // The later time wins, and another gateway's account stays.
    for (id, at) in [
        ("p@a", Some(t + secs(9))),
        ("p@b", Some(t)),
        ("other@b", Some(t - secs(9))),
        ("p@gone", None),
        ("q", None),
    ] {
        assert_eq!(loaded.last(id, t), at, "{id}");
    }
    let text = std::fs::read_to_string(dir.join("served.json")).unwrap();
    assert!(!text.contains("gone") && !text.contains("\"q\""), "{text}");
}

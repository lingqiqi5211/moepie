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
    // The newest and the longest rests are the ones that stay.
    let newest = Target {
        key: "provider",
        model: "unknown-19999",
        ..target()
    };
    let r = table.active(newest, at).unwrap().clone();
    assert_eq!(table.active(target(), at).unwrap().until, credit.until);
    // Its next failure climbs on, and a month of silence forgets it.
    let next = decide(newest, 404, "model not found", r.until, &table);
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
fn files_written_after_the_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let (t, at) = (target(), now());
    let mut table = RestTable::default();
    assert!(table.take_unsaved(at).is_none());
    table.record(one(402, "out of credit").rest.unwrap(), at);
    let file = table.take_unsaved(at).unwrap();
    // The table keeps working while the copy is on its way to disk.
    assert!(!table.needs_save());
    table.success(t, at);
    assert!(table.needs_save());
    file.write(dir).unwrap();
    let mut loaded = RestTable::default();
    loaded.load(dir, |_| true, at).unwrap();
    assert_eq!(loaded.active(t, at).unwrap().until, at + secs(1800));
    // A failed write leaves the change for the next try.
    let blocked = dir.join("file");
    std::fs::write(&blocked, b"").unwrap();
    assert!(table.take_unsaved(at).unwrap().write(&blocked).is_err());
    assert!(!table.needs_save());
    table.save_failed();
    table.take_unsaved(at).unwrap().write(dir).unwrap();
    let mut loaded = RestTable::default();
    loaded.load(dir, |_| true, at).unwrap();
    assert!(loaded.active(t, at).is_none());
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
    let batch = s.take_due(t).unwrap();
    assert!(s.due().is_none() && s.take_due(t).is_none());
    assert!(batch.write(&dir.join("served.json"), t).is_err());
    s.save_failed(t);
    assert_eq!(s.due(), Some(t + secs(2)));
    s.take_due(t).unwrap().write(dir, t).unwrap();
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

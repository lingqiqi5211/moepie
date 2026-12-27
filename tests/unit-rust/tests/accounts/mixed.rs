use super::*;
use serde_json::value::RawValue;

const DAMAGE: &str = "damaged primary";
const TARGET: &str = r#"{"agent":"pool","user":"North","id":"a","on":true,"auth":{"token":"old"},"extra":[1e100, 2]}"#;
const OTHER: &str = r#"{"agent":"other","user":"West","id":"a","auth":{"token":"unrelated"}}"#;
const MISSING: &str =
    r#"{"agent":"other", "user":"Missing", "extra":123456789012345678901234567890}"#;
const DUE: &str =
    r#"{"agent":"other","user":"Due","id":"d","offUntil":"1970-01-01T00:00:01Z","paused":true}"#;
const SIBLING: &str = r#"{"agent":"pool","user":"South","offUntil":"1970-01-01T00:00:01Z"}"#;
const UNKNOWN: &str = r#"{"agent":"future", "user":"West", "opaque":[1e100, 2]}"#;

fn providers_with_other() -> Arc<ProviderSet> {
    let mut other = provider();
    other.id = "other".into();
    Arc::new(ProviderSet {
        version: 1,
        providers: vec![provider(), other],
    })
}

fn assert_isolated(store: &Library, ps: &Arc<ProviderSet>, discovery: Discovery) {
    let snapshot = store.snapshot(ps, later()).unwrap();
    assert_eq!(snapshot.discovery, discovery);
    assert!(snapshot.unavailable.contains("other"));
    assert!(!snapshot.accounts.contains_key("other"));
    assert_eq!(snapshot.accounts["pool"].len(), 2);
}

fn check_other(store: &Arc<Library>, home: &TestSandbox, auth: &RawValue) {
    let other = AccountKey {
        provider: "other".into(),
        id: "a".into(),
    };
    let blocked = store.saved("other").unwrap();
    assert_eq!(blocked.get(&other).err(), Some(Error::NotFound));
    // Even a matching, readable row in the rejected pool cannot be written back.
    let source = Arc::new(StoredSource("other".into()));
    let reader = Arc::new(Library::new(home.home(), clock(), vec![source]).unwrap());
    let row = reader.saved("other").unwrap().get(&other).unwrap();
    assert_eq!(
        blocked.renew(&row, auth, None, later()),
        Err(Error::NotFound)
    );
}

fn mixed(recovered: bool, invalid: &str) {
    let home = TestSandbox::new();
    let ps = providers_with_other();
    let path = home.path("logins.json");
    let backup = home.path("logins.json.bak");
    let archive = home.path("logins.json.bad-19700101-000000");
    let nested = format!(r#"{{"agent":"future","user":"Copy","opaque":{TARGET}}}"#);
    let originals = [
        SIBLING, OTHER, invalid, &nested, TARGET, DUE, MISSING, UNKNOWN,
    ];
    let good = format!("\u{feff}[\n  {}\n]\n", originals.join(",\r\n  "));
    let primary = if recovered { DAMAGE } else { &good };
    fs::write(&path, primary).unwrap();
    if recovered {
        fs::write(&backup, &good).unwrap();
    }
    let open = || Arc::new(Library::for_gateway(home.home(), clock(), &ps, NOW, None).unwrap());
    let store = open();
    assert_isolated(
        &store,
        &ps,
        if recovered {
            Discovery::Recovered
        } else {
            Discovery::Enabled
        },
    );
    let changes = store.subscribe();
    let auth = to_raw_value(&json!({"token":"new"})).unwrap();
    check_other(&store, &home, &auth);
    let saved = store.saved("pool").unwrap();
    let old = saved.get(&key("a")).unwrap();
    assert_eq!(
        store
            .saved("other")
            .unwrap()
            .renew(&old, &auth, None, later()),
        Err(Error::Conflict)
    );
    let patch = to_raw_value(&json!({"plan":"edited"})).unwrap();
    let edit = Replacement {
        previous: Some(&old),
        record: &patch,
        state: None,
    };
    assert_eq!(saved.save(&[edit], later()), Err(Error::InvalidData));
    assert_eq!(
        store.edit(set("a", Setting::Off), later()),
        Err(Error::InvalidData)
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), primary);
    assert!(!changes.has_changed().unwrap());
    saved.renew(&old, &auth, Some("Team"), later()).unwrap();
    assert!(changes.has_changed().unwrap());
    assert_eq!(fs::read_to_string(&backup).unwrap(), good);
    assert_eq!(archive.exists(), recovered);
    if recovered {
        assert_eq!(fs::read_to_string(&archive).unwrap(), DAMAGE);
    }
    let after = fs::read_to_string(&path).unwrap();
    let rows: Vec<Box<RawValue>> =
        serde_json::from_str(after.strip_prefix('\u{feff}').unwrap()).unwrap();
    assert_eq!(rows.len(), originals.len());
    let renewed = saved.get(&key("a")).unwrap();
    let (prefix, suffix) = good.rsplit_once(TARGET).unwrap();
    assert!(after == format!("{prefix}{}{suffix}", renewed.record.get()));
    for (before, after) in originals.into_iter().zip(rows) {
        if before == TARGET {
            assert!(after.get().contains("[1e100, 2]"));
            let row: Value = serde_json::from_str(after.get()).unwrap();
            assert_eq!(row["auth"]["token"], "new");
            assert_eq!(row["renewed"], later().to_string());
        } else {
            assert!(before == after.get(), "unrelated record changed or moved");
        }
    }
    for view in [store, open()] {
        assert_isolated(&view, &ps, Discovery::Enabled);
        let row = view.saved("pool").unwrap().get(&key("a")).unwrap();
        assert_eq!(row.login.plan, "Team");
        check_other(&view, &home, &auth);
    }
}

fn invalid_rows() -> [&'static str; 4] {
    [
        r#"{"agent":"other","user":"Bad","id":"bad/id"}"#,
        r#"{"agent":"other","user":"Duplicate","id":"d"}"#,
        r#"{"agent":"other","user":"Case duplicate","id":"A"}"#,
        r#"{"agent":"other","user":" ","id":"blank"}"#,
    ]
}

#[test]
fn healthy_primary_rotation_preserves_unavailable_providers() {
    for invalid in invalid_rows() {
        mixed(false, invalid);
    }
}

#[test]
fn confirmed_backup_rotation_preserves_unavailable_providers() {
    for invalid in invalid_rows() {
        mixed(true, invalid);
    }
}

#[test]
fn standalone_rotation_keeps_legacy_preparation() {
    let home = TestSandbox::new();
    let path = home.path("logins.json");
    fs::write(&path, format!("[{TARGET},{SIBLING}]")).unwrap();
    let store = library(home.home());
    let saved = store.saved("pool").unwrap();
    let old = saved.get(&key("a")).unwrap();
    let auth = to_raw_value(&json!({"token":"new"})).unwrap();
    saved.renew(&old, &auth, None, later()).unwrap();
    let rows: Vec<Value> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(rows[0]["auth"]["token"], "new");
    assert_eq!(rows[1]["user"], "South");
    assert!(rows[1]["id"].as_str().is_some_and(|id| !id.is_empty()));
    assert!(rows[1].get("offUntil").is_none());
    assert_eq!(rows[1]["on"], true);
}

#[test]
fn unrelated_primary_edit_requires_fresh_checkout_for_persistence_only() {
    let (home, editor) = fixture();
    let open =
        || Arc::new(Library::for_gateway(home.home(), clock(), &providers(), NOW, None).unwrap());
    let store = open();
    assert_eq!(
        store.snapshot(&providers(), NOW).unwrap().discovery,
        Discovery::Enabled
    );
    let saved = store.saved("pool").unwrap();
    let old = saved.get(&key("a")).unwrap();
    let auth = to_raw_value(&json!({"token":"rotated-once"})).unwrap();
    editor.edit(set("b", Setting::Off), NOW).unwrap();
    let before = fs::read(home.path("logins.json")).unwrap();
    assert_eq!(
        saved.renew(&old, &auth, None, later()),
        Err(Error::Conflict)
    );
    assert_eq!(fs::read(home.path("logins.json")).unwrap(), before);
    let next = open();
    assert_eq!(
        next.snapshot(&providers(), NOW).unwrap().discovery,
        Discovery::Enabled
    );
    let fresh = next.saved("pool").unwrap();
    let current = fresh.get(&old.login.key).unwrap();
    assert_eq!(current.login.key, old.login.key);
    assert!(current.record.get() == old.record.get());
    fresh.renew(&current, &auth, None, later()).unwrap();
    assert!(!fresh.get(&key("b")).unwrap().login.on);
    assert!(
        fresh
            .get(&key("a"))
            .unwrap()
            .record
            .get()
            .contains("rotated-once")
    );
    assert_eq!(fs::read(home.path("logins.json.bak")).unwrap(), before);
}

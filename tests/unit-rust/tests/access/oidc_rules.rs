use super::*;
use oidc::{Error as Problem, Rule};
fn setup_rules() -> (TestSandbox, KeyStore, Credential, Rule) {
    let h = TestSandbox::new();
    let s = KeyStore::create(&h.path("v2/gateway-keys.json")).unwrap();
    let k = s.add("owner", NewKey::Generated).unwrap();
    issuer(&s, &k);
    let r = Rule {
        key: k.key.id.clone(),
        claims: [("repository".into(), "org/app".into())].into(),
        ..Default::default()
    };
    (h, s, k, r)
}
#[test]
fn rejected_add_leaves_no_rule_files() {
    let (h, _, _, rule) = setup_rules();
    let mut broad = rule.clone();
    broad.claims.insert("repository".into(), "org/*".into());
    let mut orphan = rule;
    orphan.key = "missing".into();
    for (invalid, expected) in [(broad, Problem::Scope), (orphan, Problem::Parent)] {
        assert_eq!(oidc::add(h.home(), invalid).err(), Some(expected));
        assert!(!oidc::path(h.home()).exists());
        assert!(!h.path("v2/oidc-rules.json.bak").exists());
        assert!(!h.path("v2/oidc-rules.json.lock").exists());
    }
}
#[test]
fn storage_and_parent_changes() {
    let (h, s, k, r) = setup_rules();
    let root = h.home();
    let p = oidc::path(root);
    assert_eq!(p, h.path("v2/oidc-rules.json"));
    let legacy = h.path("oidc-rules.json");
    fs::write(&legacy, b"untouched").unwrap();
    assert!(oidc::rules(root).unwrap().is_empty());
    assert!(!p.exists());
    let mut saved = oidc::add(root, r).unwrap();
    let first = fs::read(&p).unwrap();
    assert_eq!(saved.id.len(), 12);
    assert_eq!(saved.issuer, oidc::GITHUB);
    assert_eq!(saved.audience, format!("magpie-{}", saved.id));
    assert_eq!(saved.ttl, 3600);
    let expected = json!([{"id":saved.id,"key":k.key.id,"issuer":oidc::GITHUB,"audience":saved.audience,"ttl":3600,"claims":{"repository":"org/app"}}]);
    assert_eq!(serde_json::from_slice::<Value>(&first).unwrap(), expected);
    let revision = oidc::read_raw(root).unwrap().revision;
    saved.ttl = 120;
    oidc::update(root, &revision, 0, saved).unwrap();
    assert_eq!(fs::read(h.path("v2/oidc-rules.json.bak")).unwrap(), first);
    assert_eq!(oidc::remove(root, &revision, 0), Err(Problem::Conflict));
    let active = oidc::rules(root).unwrap();
    assert_eq!(active[0].lifetime.as_secs(), 120);
    assert!(active[0].claims["repository"].is_match("org/app"));
    edit(&s, &k, Edit::Enabled(false)).unwrap();
    assert!(oidc::rules(root).unwrap().is_empty());
    edit(&s, &k, Edit::Remove).unwrap();
    let list = oidc::read_raw(root).unwrap();
    assert_eq!(list.entries[0].problem, Some(Problem::Parent));
    assert!(oidc::rules(root).unwrap().is_empty());
    oidc::remove(root, &list.revision, 0).unwrap();
    assert_eq!(fs::read(&p).unwrap(), b"[]\n");
    assert_eq!(fs::read(legacy).unwrap(), b"untouched");
}
#[test]
fn validate_and_repair_without_losing_other_entries() {
    let (h, s, k, r) = setup_rules();
    let root = h.home();
    let valid = json!({"id":"a","key":k.key.id,"issuer":oidc::GITHUB,"audience":"ci","claims":{"repository":"org/project"},"ttl":60});
    let mut rows = vec![valid.clone(), json!({"extra":7}), json!(null)];
    for (field, value) in [
        ("key", json!("missing")),
        ("issuer", json!("http://local")),
        ("ttl", json!(-1)),
        ("audience", json!("")),
        ("claims", json!({"repository":"org/*"})),
        ("claims", json!({"repository":"org/app","ref":"["})),
        ("future", json!(1)),
    ] {
        let mut v = valid.clone();
        v["id"] = json!(rows.len().to_string());
        v[field] = value;
        rows.push(v);
    }
    for field in ["id", "key", "issuer", "audience", "claims", "ttl"] {
        let mut v = valid.clone();
        v["id"] = json!(rows.len().to_string());
        v.as_object_mut().unwrap().remove(field);
        rows.push(v);
    }
    let keys = s.list().unwrap().keys;
    let migration = oidc::validate_and_encode(&serde_json::to_vec(&rows).unwrap(), &keys).unwrap();
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&migration.bytes).unwrap(),
        rows
    );
    assert_eq!(migration.entries.len(), rows.len());
    assert!(migration.entries[0].problem.is_none());
    assert!(migration.entries[1..].iter().all(|e| e.problem.is_some()));
    assert_eq!(migration.entries[8].problem, Some(Problem::Claims));
    let p = oidc::path(root);
    assert!(!p.exists());
    fs::write(&p, migration.bytes).unwrap();
    assert_eq!(oidc::rules(root).unwrap().len(), 1);
    let raw = oidc::read_raw(root).unwrap();
    assert_eq!(raw.entries[2].raw.get(), "null");
    let fixed = oidc::update(root, &raw.revision, 1, r).unwrap();
    assert_eq!(oidc::rules(root).unwrap().len(), 2);
    rows[1] = json!(fixed);
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&fs::read(p).unwrap()).unwrap(),
        rows
    );
}
#[test]
fn concurrent_edits_and_failed_backup() {
    let (h, _, _, r) = setup_rules();
    let root = h.home();
    thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| oidc::add(root, r.clone()).unwrap());
        }
    });
    assert_eq!(oidc::rules(root).unwrap().len(), 4);
    let p = oidc::path(root);
    let bak = h.path("v2/oidc-rules.json.bak");
    let before = fs::read(&p).unwrap();
    fs::remove_file(&bak).unwrap();
    fs::create_dir(&bak).unwrap();
    assert!(matches!(oidc::add(root, r.clone()), Err(Problem::Backup)));
    assert_eq!(fs::read(&p).unwrap(), before);
    fs::write(&p, b"broken").unwrap();
    assert!(matches!(oidc::add(root, r), Err(Problem::Document)));
    assert_eq!(fs::read(p).unwrap(), b"broken");
    assert_eq!(
        fs::read(h.path("v2/oidc-rules.json.bad-1")).unwrap(),
        b"broken"
    );
}

#[path = "access/boundaries.rs"]
mod boundaries;
mod groups;
#[path = "access/oidc_rules.rs"]
mod oidc_rules;
use jiff::Timestamp;
use moepie_core::{
    access::*,
    budget::{Limit, Period},
};
use moepie_core::{
    catalog::Preferences,
    routes::groups::{Config, Snapshot},
};
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json};
use std::{fs, thread, time::Duration};

const NOW: Timestamp = Timestamp::UNIX_EPOCH;
#[test]
fn explicit_catalog_has_no_key_file() {
    let store = KeyStore::unconfigured();
    let check = |s: &str| store.check_request(&[s.to_owned()], NOW, false).0;
    assert!(matches!(check("magpie"), Ok(None)));
    assert!(matches!(check("sk-magpie-removed"), Err(Denied::Unknown)));
    assert!(matches!(store.list(), Err(Error::Missing)));
    assert!(matches!(
        store.add("unused", NewKey::Generated),
        Err(Error::Missing)
    ));
}

fn setup() -> (TestSandbox, KeyStore, Credential) {
    let h = TestSandbox::new();
    let s = KeyStore::create(&h.path(FILE_NAME)).unwrap();
    let k = s.add("owner", NewKey::Generated).unwrap();
    (h, s, k)
}
fn edit(s: &KeyStore, k: &Credential, e: Edit) -> Result<(), Error> {
    s.edit(&k.key.id, &s.list()?.revision, e, NOW)
}
fn who(s: &KeyStore, k: &Credential) -> Identity {
    s.check(k.secret(), NOW).unwrap()
}
fn strings(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| s.to_string()).collect()
}
fn accounts(ids: &[&str]) -> Accounts {
    let known = [
        ("a", "one", "First"),
        ("a", "two", "Second"),
        ("a", "three", "Third"),
        ("b", "main", "Other"),
    ]
    .map(|(provider, id, label)| AccountRef {
        provider,
        id,
        label,
    });
    Accounts::resolve(&strings(ids), &known).unwrap()
}
fn request() -> Issue {
    Issue {
        ttl: MIN_TTL,
        ..Default::default()
    }
}
fn issuer(s: &KeyStore, k: &Credential) -> Identity {
    edit(s, k, Edit::Issues(true)).unwrap();
    who(s, k)
}
fn data(h: &TestSandbox) -> Value {
    serde_json::from_slice(&fs::read(h.path(FILE_NAME)).unwrap()).unwrap()
}
fn replace(h: &TestSandbox, file: &Value) {
    fs::write(h.path(FILE_NAME), serde_json::to_vec(file).unwrap()).unwrap();
}

#[test]
fn negative_hints_follow_issuer_access() {
    let (_h, s, k) = setup();
    let parent = issuer(&s, &k);
    let child = s.issue(Some(&parent), request(), NOW).unwrap();
    let keys = [child.secret().to_owned()];
    let excluded = || {
        s.check_request(&[], NOW, true)
            .1
            .unwrap()
            .excludes(&s, &keys)
    };
    assert!(!excluded());
    edit(&s, &k, Edit::Enabled(false)).unwrap();
    assert!(excluded());
    edit(&s, &k, Edit::Enabled(true)).unwrap();
    edit(&s, &child, Edit::Models(strings(&["a/x"]))).unwrap();
    edit(&s, &k, Edit::Models(strings(&["b/y"]))).unwrap();
    assert!(excluded());
    edit(&s, &k, Edit::Models(strings(&["a/*"]))).unwrap();
    assert!(!excluded());
}

#[test]
fn request_keys_and_negative_hints() {
    let (h, s, k) = setup();
    let keys = ["wrong".to_owned(), "sk-magpie-removed".to_owned()];
    let (denied, hints) = s.check_request(&keys, NOW, true);
    assert!(matches!(denied, Err(Denied::Unknown)));
    let hints = hints.unwrap();
    assert!(hints.excludes(&s.clone(), &keys));
    assert!(!hints.excludes(&KeyStore::new(h.path(FILE_NAME)), &keys));
    let both = [keys[1].clone(), k.secret().to_owned()];
    assert!(!hints.excludes(&s, &both));
    let (result, unused) = s.check_request(&both, NOW, true);
    assert_eq!(result.unwrap().unwrap().key_id, k.key.id);
    assert!(unused.is_none());
    edit(&s, &k, Edit::Enabled(false)).unwrap();
    assert!(!hints.excludes(&s, &keys));
    let (result, hints) = s.check_request(&both, NOW, true);
    assert!(matches!(result, Err(Denied::Refused(_))));
    assert!(hints.unwrap().excludes(&s, &both));
    let (result, hints) = s.check_request(&keys[..1], NOW, false);
    assert!(matches!(result, Ok(None)));
    assert!(hints.is_none());
}

#[test]
fn lifecycle() {
    let (h, s, k) = setup();
    assert!(k.secret().starts_with(PREFIX) && k.secret().len() == PREFIX.len() + 48);
    let stale = s.list().unwrap().revision;
    let old = who(&s, &k);
    edit(&s, &k, Edit::Rename(" new ".into())).unwrap();
    assert_eq!(s.rotate(&k.key.id, &stale).unwrap_err(), Error::Conflict);
    let next = s.rotate(&k.key.id, &s.list().unwrap().revision).unwrap();
    let other = KeyStore::new(h.path(FILE_NAME));
    assert!(!other.still_valid(&old, NOW));
    assert_eq!(other.check(k.secret(), NOW).unwrap_err(), Denied::Unknown);
    assert_eq!(who(&other, &next).key_name, "new");
    assert_eq!(who(&other, &next).key_id, old.key_id);
    edit(&s, &next, Edit::Enabled(false)).unwrap();
    assert!(matches!(
        s.check(next.secret(), NOW),
        Err(Denied::Refused(_))
    ));
    assert!(!s.on(&old.key_id, NOW));
    edit(&s, &next, Edit::Enabled(true)).unwrap();
    assert!(s.on(&old.key_id, NOW));
    edit(&s, &next, Edit::Remove).unwrap();
    assert!(!s.on(&old.key_id, NOW));
}

#[test]
fn copy_and_mask() {
    let (h, s, first) = setup();
    let raw = "fixture-private-0042";
    let k = s.add("demo", NewKey::Custom(&format!(" {raw}\n"))).unwrap();
    let info = s.list().unwrap();
    assert_eq!(info.keys[1].masked, "…0042");
    assert!(s.copy(&k.key.id).unwrap().secret() == raw);
    assert!(s.named(raw).unwrap() && !s.named("unknown-value").unwrap());
    assert!(s.named(first.secret()).unwrap());
    assert!(s.add(" ", NewKey::Generated).is_err());
    assert!(s.add(&"中".repeat(121), NewKey::Generated).is_err());
    let duplicate = s.add("other", NewKey::Custom(raw)).unwrap_err();
    let dump = format!("{info:?} {k:?} {:?} {duplicate:?} {duplicate}", who(&s, &k));
    assert!(!dump.contains(raw));
    for invalid in [
        "too",
        "has space",
        "sk-magpie-test",
        "nonascii中",
        &"a".repeat(257),
    ] {
        assert!(s.add("other", NewKey::Custom(invalid)).is_err());
    }
    assert_eq!(
        s.add("short", NewKey::Custom("abcd1234"))
            .unwrap()
            .key
            .masked,
        "…"
    );
    edit(&s, &k, Edit::Move(0)).unwrap();
    assert_eq!(s.list().unwrap().keys[0].id, k.key.id);
    edit(&s, &k, Edit::Enabled(false)).unwrap();
    let rotated = s.rotate(&k.key.id, &s.list().unwrap().revision).unwrap();
    assert!(rotated.key.off && rotated.secret().starts_with(PREFIX));
    assert!(!s.named(raw).unwrap());
    assert_eq!(s.check(raw, NOW).unwrap_err(), Denied::Unknown);
    assert!(matches!(
        s.check(rotated.secret(), NOW),
        Err(Denied::Refused(_))
    ));
    assert_eq!(who(&s, &first).key_id, first.key.id);
    let mut bad = data(&h);
    bad["keys"][0]["key"]["limits"] = json!([{"period":raw,"tokens":12}]);
    replace(&h, &bad);
    let e = s.list().unwrap_err();
    assert!(!format!("{e:?} {e}").contains(raw));
}

#[test]
fn sharing_and_browser() {
    let (h, s, k) = setup();
    let parent = issuer(&s, &k);
    let child = s.issue(Some(&parent), request(), NOW).unwrap();
    edit(&s, &k, Edit::BrowserOnly).unwrap();
    assert!(who(&s, &k).browser && !who(&s, &k).issues && who(&s, &child).browser);
    assert!(edit(&s, &k, Edit::Issues(true)).is_err());
    assert!(s.issue(Some(&parent), request(), NOW).is_err());
    let lan = s.add("LAN", NewKey::Sharing).unwrap();
    assert!(who(&s, &lan).default && !who(&s, &k).default);
    assert!(edit(&s, &lan, Edit::BrowserOnly).is_err());
    assert!(s.sharing(true, NOW).unwrap().unwrap().secret() == lan.secret());
    edit(&s, &lan, Edit::Enabled(false)).unwrap();
    assert!(s.sharing(true, NOW).unwrap().is_none());
    assert!(
        KeyStore::new(h.home())
            .sharing(false, NOW)
            .unwrap()
            .is_none()
    );
}

#[test]
fn unreadable_never_uses_old_grants() {
    let (h, s, k) = setup();
    let path = h.path(FILE_NAME);
    let prior = who(&s, &k);
    let original = fs::read(&path).unwrap();
    edit(&s, &k, Edit::Enabled(false)).unwrap();
    let backup = h.path("gateway-keys.json.bak");
    assert!(fs::read(&backup).unwrap() == original);
    let mut malformed = data(&h);
    malformed["keys"][0]["key"]
        .as_object_mut()
        .unwrap()
        .remove("off");
    replace(&h, &malformed);
    let bad = fs::read(&path).unwrap();
    assert_eq!(s.check(k.secret(), NOW).unwrap_err(), Denied::Unreadable);
    assert!(!s.still_valid(&prior, NOW));
    assert!(s.add("demo", NewKey::Generated).is_err());
    assert!(fs::read(h.path("gateway-keys.json.bad-1")).unwrap() == bad);
    assert!(fs::read(&path).unwrap() == bad && fs::read(&backup).unwrap() == original);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&path, &backup, &h.path("gateway-keys.json.bad-1")] {
            assert_eq!(p.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
    fs::remove_file(&path).unwrap();
    assert_eq!(s.list().unwrap_err(), Error::Missing);
    fs::create_dir(&path).unwrap();
    assert_eq!(s.check(k.secret(), NOW).unwrap_err(), Denied::Unreadable);
}

#[cfg(unix)]
#[test]
fn linked_path_shares_revision_and_private_backup() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let (h, s, k) = setup();
    let alias = h.path("gateway alias 密钥.json");
    symlink(FILE_NAME, &alias).unwrap();
    let other = KeyStore::new(&alias);
    let rev = s.list().unwrap().revision;
    let next = other.rotate(&k.key.id, &rev).unwrap();
    assert_eq!(s.rotate(&k.key.id, &rev).unwrap_err(), Error::Conflict);
    assert_eq!(who(&s, &next).key_id, k.key.id);
    assert!(alias.is_symlink());
    for file in [FILE_NAME, "gateway-keys.json.bak"] {
        assert_eq!(
            h.path(file).metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    fs::remove_file(h.path(FILE_NAME)).unwrap();
    assert!(matches!(KeyStore::create(&alias), Err(Error::Io)));
    assert_eq!(
        other.check(next.secret(), NOW).unwrap_err(),
        Denied::Unreadable
    );
}

#[test]
fn malformed_scope_and_duplicate_identity_fail_closed() {
    let (h, s, k) = setup();
    let file = data(&h);
    for field in ["off", "expires", "issuer", "models", "accounts", "limits"] {
        let mut bad = file.clone();
        bad["keys"][0]["key"].as_object_mut().unwrap().remove(field);
        replace(&h, &bad);
        assert_eq!(
            s.check(k.secret(), NOW).unwrap_err(),
            Denied::Unreadable,
            "{field}"
        );
    }
    let mut bad = file.clone();
    bad["keys"][0]["key"]["accounts"] = json!(["broken"]);
    replace(&h, &bad);
    assert_eq!(s.check(k.secret(), NOW).unwrap_err(), Denied::Unreadable);
    for field in ["secret", "id"] {
        let mut bad = file.clone();
        let mut duplicate = file["keys"][0].clone();
        if field == "secret" {
            duplicate["key"]["id"] = json!("second");
        } else {
            duplicate["secret"] = json!("different-value");
        }
        bad["keys"].as_array_mut().unwrap().push(duplicate);
        replace(&h, &bad);
        assert_eq!(s.check(k.secret(), NOW).unwrap_err(), Denied::Unreadable);
    }
}

#[test]
fn future_versions_are_untouched() {
    let (h, s, k) = setup();
    let mut file = data(&h);
    file["version"] = json!(2);
    file["keys"] = json!({"future":true});
    replace(&h, &file);
    assert_eq!(s.check(k.secret(), NOW).unwrap_err(), Denied::Unreadable);
    assert_eq!(s.list().unwrap_err(), Error::NewerVersion);
    assert_eq!(
        s.add("new", NewKey::Generated).unwrap_err(),
        Error::NewerVersion
    );
    assert!(!h.path("gateway-keys.json.bad-1").exists());
    assert!(data(&h) == file);
}

#[test]
fn parallel_rotation() {
    let (h, s, k) = setup();
    let prior = who(&s, &k);
    let barrier = std::sync::Barrier::new(4);
    thread::scope(|t| {
        for _ in 0..3 {
            t.spawn(|| {
                let local = KeyStore::new(h.path(FILE_NAME));
                barrier.wait();
                for _ in 0..16 {
                    match local.check(k.secret(), NOW) {
                        Ok(v) => assert_eq!(v.key_id, prior.key_id),
                        Err(e) => assert_eq!(e, Denied::Unknown),
                    }
                    let current = local.copy(&k.key.id).unwrap();
                    assert_eq!(current.key.name, "owner");
                }
                local.add("another", NewKey::Generated).unwrap();
            });
        }
        barrier.wait();
        for _ in 0..8 {
            let result = s.rotate(&k.key.id, &s.list().unwrap().revision);
            assert!(result.is_ok() || matches!(result, Err(Error::Conflict)));
        }
    });
    assert_eq!(s.list().unwrap().keys.len(), 4);
    assert!(!s.still_valid(&prior, NOW));
}

#[test]
fn interrupted_replace() {
    let (h, s, k) = setup();
    let path = h.path(FILE_NAME);
    let previous = fs::read(&path).unwrap();
    let next = s.rotate(&k.key.id, &s.list().unwrap().revision).unwrap();
    let committed = fs::read(&path).unwrap();
    // Crash image after backing up the primary and writing half of the temp.
    fs::write(
        h.path(".gateway-keys.json.123-1.tmp"),
        &previous[..previous.len() / 2],
    )
    .unwrap();
    let reopened = KeyStore::new(&path);
    assert!(reopened.check(k.secret(), NOW).is_err());
    assert!(reopened.check(next.secret(), NOW).is_ok());
    // Failure between preparing the new bytes and replacing the primary.
    let backup = h.path("gateway-keys.json.bak");
    fs::remove_file(&backup).unwrap();
    fs::create_dir(backup).unwrap();
    assert_eq!(
        edit(&reopened, &next, Edit::Remove).unwrap_err(),
        Error::Backup
    );
    assert!(fs::read(&path).unwrap() == committed);
    assert!(reopened.check(next.secret(), NOW).is_ok());
}

#[test]
fn expiry_and_pruning() {
    let (_h, s, k) = setup();
    for ttl in [
        MIN_TTL - Duration::from_nanos(1),
        MAX_TTL + Duration::from_nanos(1),
    ] {
        assert!(s.issue(None, Issue { ttl, ..request() }, NOW).is_err());
    }
    let long = s
        .issue(
            None,
            Issue {
                ttl: MAX_TTL,
                ..request()
            },
            NOW,
        )
        .unwrap();
    assert_eq!(long.key.expires, Some(NOW + MAX_TTL));
    let child = s.issue(None, request(), NOW).unwrap();
    let w = who(&s, &child);
    assert!(!w.key_name.is_empty());
    assert!(s.still_valid(&w, NOW + MIN_TTL - Duration::from_nanos(1)));
    assert!(matches!(
        s.check(child.secret(), NOW + MIN_TTL),
        Err(Denied::Refused(why)) if why.contains("expired at 1970-01-01T00:01:00Z")
    ));
    assert!(!s.on(&child.key.id, NOW + MIN_TTL));
    assert!(!s.still_valid(&w, NOW + MIN_TTL));
    assert!(edit(&s, &child, Edit::Issues(true)).is_err());
    assert_eq!(s.prune(NOW + Duration::from_secs(3659)).unwrap(), 0);
    assert_eq!(s.prune(NOW + Duration::from_secs(3660)).unwrap(), 1);
    assert_eq!(s.check(child.secret(), NOW).unwrap_err(), Denied::Unknown);
    assert!(s.revoke_issued(&k.key.id, None, NOW).is_err());
}

#[test]
fn issuer_changes_immediately() {
    let (h, s, k) = setup();
    assert!(s.issue(Some(&who(&s, &k)), request(), NOW).is_err());
    let parent = issuer(&s, &k);
    edit(&s, &k, Edit::Models(strings(&["a/*"]))).unwrap();
    let make = |model: &str| {
        s.issue(
            Some(&parent),
            Issue {
                models: strings(&[model]),
                ..request()
            },
            NOW,
        )
    };
    assert!(make("b/x").is_err());
    let child = make("a/x").unwrap();
    let w = who(&s, &child);
    assert!(!w.issues && s.issue(Some(&w), request(), NOW).is_err());
    edit(&s, &child, Edit::Models(strings(&["a/x", "b/y"]))).unwrap();
    assert_eq!(s.refresh(&w, NOW).unwrap().models, ["a/x"]);
    edit(&s, &k, Edit::Models(strings(&["a/y"]))).unwrap();
    assert!(matches!(
        s.check(child.secret(), NOW),
        Err(Denied::Refused(_))
    ));
    assert!(!s.still_valid(&w, NOW));
    edit(&s, &k, Edit::Models(vec![])).unwrap();
    edit(&s, &child, Edit::Quotas(true)).unwrap();
    assert!(!who(&s, &child).quotas);
    edit(&s, &k, Edit::Quotas(true)).unwrap();
    assert!(who(&s, &child).quotas);
    edit(&s, &k, Edit::Enabled(false)).unwrap();
    assert!(!s.still_valid(&w, NOW) && make("a/x").is_err());
    edit(&s, &k, Edit::Enabled(true)).unwrap();
    let mut f = data(&h);
    let end = NOW + Duration::from_secs(30);
    f["keys"][0]["key"]["expires"] = json!(end.to_string());
    replace(&h, &f);
    assert_eq!(s.refresh(&w, NOW).unwrap().expires, Some(end));
    assert_eq!(make("a/x").unwrap().key.expires, Some(end));
    assert!(matches!(
        s.check(child.secret(), end),
        Err(Denied::Refused(_))
    ));
    edit(&s, &k, Edit::Remove).unwrap();
    assert!(matches!(
        s.check(child.secret(), NOW),
        Err(Denied::Refused(_))
    ));
    assert_eq!(s.prune(NOW).unwrap(), 2);
}

#[test]
fn revoke_only_own() {
    let (_h, s, k) = setup();
    let p = issuer(&s, &k);
    edit(&s, &k, Edit::Models(strings(&["a/*"]))).unwrap();
    let inherited = s.issue(Some(&p), request(), NOW).unwrap();
    assert_eq!(who(&s, &inherited).models, ["a/*"]);
    s.revoke_issued(&inherited.key.id, Some(&p), NOW).unwrap();
    let q = issuer(&s, &s.add("other", NewKey::Generated).unwrap());
    let a = s.issue(Some(&p), request(), NOW).unwrap();
    let b = s.issue(Some(&q), request(), NOW).unwrap();
    assert_eq!(s.issued_by(Some(&p), NOW).unwrap()[0].id, a.key.id);
    assert!(s.issued_by(None, NOW).unwrap().is_empty());
    assert!(s.revoke_issued(&a.key.id, Some(&q), NOW).is_err());
    s.revoke_issued(&a.key.id, Some(&p), NOW).unwrap();
    s.revoke_issued(&b.key.id, None, NOW).unwrap();
    assert!(!s.on(&a.key.id, NOW) && !s.on(&b.key.id, NOW));
    s.rotate(&p.key_id, &s.list().unwrap().revision).unwrap();
    assert!(s.issue(Some(&p), request(), NOW).is_err());
}

#[test]
fn budgets_reuse_validated_windows() {
    let (_h, s, k) = setup();
    let p = issuer(&s, &k);
    let limit = Limit {
        tokens: 10,
        period: Period::Hours,
        hours: 2,
        ..Default::default()
    };
    edit(&s, &k, Edit::Limit(None, limit)).unwrap();
    assert!(edit(&s, &k, Edit::Limit(Some(1), limit)).is_err());
    edit(
        &s,
        &k,
        Edit::Limit(
            Some(1),
            Limit {
                tokens: 20,
                ..Default::default()
            },
        ),
    )
    .unwrap();
    let later = NOW + Duration::from_secs(10);
    s.edit(
        &p.key_id,
        &s.list().unwrap().revision,
        Edit::Reset(Some(1)),
        later,
    )
    .unwrap();
    let child = s
        .issue(
            Some(&p),
            Issue {
                ttl: Duration::from_secs(3601),
                cost: 1.25,
                tokens: 123,
                ..request()
            },
            later,
        )
        .unwrap();
    let w = s.check(child.secret(), later).unwrap();
    assert!(w.limited());
    let caps = w.issuer.unwrap().limits;
    assert_eq!(caps.as_slice()[0].since, Some(NOW));
    assert_eq!(caps.as_slice()[1].since, Some(later));
    assert_eq!(
        w.limits.as_slice(),
        [Limit {
            tokens: 123,
            cost: 1.25,
            since: Some(later),
            ..limit
        }]
    );
    assert!(
        s.issue(
            None,
            Issue {
                cost: -1.,
                ..request()
            },
            NOW
        )
        .is_err()
    );
    edit(&s, &k, Edit::Limit(None, Limit::default())).unwrap();
    assert!(!who(&s, &k).limited());
}

fn split_accounts(child: &[&str], parent: &[&str]) -> Identity {
    let (_h, s, k) = setup();
    let p = issuer(&s, &k);
    let c = s
        .issue(
            Some(&p),
            Issue {
                accounts: accounts(child),
                models: strings(&["a/*", "b/*", "c/*"]),
                ..request()
            },
            NOW,
        )
        .unwrap();
    edit(&s, &k, Edit::Models(strings(&["a/*", "b/*", "c/*"]))).unwrap();
    edit(&s, &k, Edit::Accounts(accounts(parent))).unwrap();
    who(&s, &c)
}

#[test]
fn disjoint_accounts_block_provider() {
    let w = split_accounts(&["a/one"], &["a/two"]);
    assert_eq!(w.blocked_providers, ["a"]);
    for id in ["one", "two", "three", ""] {
        assert!(!w.allows_account("A", id));
    }
}
#[test]
fn partial_overlap_keeps_shared_ids_only() {
    let w = split_accounts(&["a/one", "a/two"], &["a/TWO", "a/three"]);
    assert_eq!(w.accounts, ["a/two"]);
    assert!(
        w.allows_account("A", "Two")
            && !w.allows_account("a", "one")
            && !w.allows_account("a", "three")
    );
}
#[test]
fn other_providers_keep_their_own_scope() {
    for (c, p) in [
        (vec!["a/one", "b/main"], vec!["a/two"]),
        (vec!["a/one"], vec!["a/two", "b/main"]),
    ] {
        let w = split_accounts(&c, &p);
        assert!(w.allows_account("b", "main") && !w.allows_account("b", "other"));
        assert!(w.allows_account("c", "unknown") && !w.allows_account("a", "one"));
    }
}

#[test]
fn accounts_imply_provider_models() {
    let (_h, s, k) = setup();
    assert!(Accounts::resolve(&strings(&["a/missing"]), &[]).is_err());
    edit(&s, &k, Edit::Accounts(accounts(&[" a/First ", "A/ONE"]))).unwrap();
    let w = issuer(&s, &k);
    assert_eq!(w.accounts, ["a/one"]);
    assert_eq!(w.models, ["a/*"]);
    assert!(
        s.issue(
            Some(&w),
            Issue {
                accounts: accounts(&["a/two"]),
                ..request()
            },
            NOW
        )
        .is_err()
    );
    assert_eq!(s.replace_account("a", "one", "two").unwrap(), 1);
    assert_eq!(who(&s, &k).accounts, ["a/two"]);
}

#[test]
fn named_and_nested_groups() {
    let (_h, s, k) = setup();
    let g = groups::snap(json!({"groups":[
        {"id":"outer","members":["group/inner","b/z"]},
        {"id":"inner","members":["a/x","a/y"]}
    ]}));
    let (outer, ms) = g.find("group/outer").unwrap();
    assert_eq!(groups::paths(ms), ["a/x", "a/y", "b/z"]);
    edit(&s, &k, Edit::Accounts(accounts(&["a/one"]))).unwrap();
    edit(&s, &k, Edit::Models(strings(&["group/outer"]))).unwrap();
    let w = who(&s, &k);
    assert!(!w.allows_group(&g, &groups::group(json!({"id":"empty"})), &[]));
    assert!(w.allows_group(&g, outer, ms));
    assert!(w.allows_candidate(&g, Some(outer), &ms[0], "one"));
    assert!(!w.allows_candidate(&g, Some(outer), &ms[0], "two"));
    assert!(!w.allows_candidate(&g, None, &ms[0], "one"));
    edit(&s, &k, Edit::Models(strings(&["group/inner"]))).unwrap();
    let inner = who(&s, &k);
    assert!(inner.allows_member(&g, &ms[0]) && !inner.allows_member(&g, &ms[2]));
    assert!(!inner.allows_group(&g, outer, ms));
    edit(&s, &k, Edit::Models(strings(&["group/inner", "b/z"]))).unwrap();
    assert!(who(&s, &k).allows_group(&g, outer, ms));
    let (auto, ams) = g.find("auto/x").unwrap();
    for m in ["auto/x", "auto/*", "group/auto-x", "group/*"] {
        edit(&s, &k, Edit::Models(strings(&[m]))).unwrap();
        assert!(who(&s, &k).allows_group(&g, auto, ams));
    }
}

#[test]
fn decision_only_provider_ignores_chat_aliases() {
    let (_h, s, k) = setup();
    let mut p = groups::provider("a", &["own"]);
    p.endpoints = Default::default();
    p.decide = Some("https://relay.invalid/v1".into());
    let mut prefs = Preferences::default();
    prefs.model_ids.insert("a/local".into(), "own".into());
    let g = Snapshot::build(groups::inputs(vec![p], prefs), Config::default());
    edit(&s, &k, Edit::Models(strings(&["a/local"]))).unwrap();
    let w = who(&s, &k);
    assert!(w.allows_model(&g, "a", "local"));
    assert!(!w.allows_model(&g, "a", "own"));
}

#[test]
fn patterns_and_renames() {
    let (_h, s, k) = setup();
    let mut prefs = Preferences::default();
    prefs.model_ids.insert("a/local".into(), "own".into());
    let g = Snapshot::build(
        groups::inputs(vec![groups::provider("a", &["own"])], prefs),
        Config::default(),
    );
    edit(
        &s,
        &k,
        Edit::Models(strings(&[" a/own ", "A/OWN", "b/*-mini", "a/one.*+*"])),
    )
    .unwrap();
    let w = who(&s, &k);
    assert_eq!(w.models.len(), 3);
    assert!(w.allows_model(&g, "a", "local") && !w.allows_model(&g, "b", "local"));
    assert!(w.allows_model(&g, "B", "m/x-mini") && !w.allows_model(&g, "b", "m/x"));
    assert!(w.allows_model(&g, "a", "one.X+Y") && !w.allows_model(&g, "a", "oneX+Y"));
    assert_eq!(s.move_model("A/own", "a/local").unwrap(), 1);
    let w = who(&s, &k);
    assert_eq!(w.models, ["a/local", "b/*-mini", "a/one.*+*"]);
    assert!(w.allows_model(&g, "a", "own"));
    for bad in ["no-slash", "/m", "a/", &format!("a/{}", "x".repeat(299))] {
        assert!(edit(&s, &k, Edit::Models(strings(&[bad]))).is_err());
    }
    assert!(
        edit(
            &s,
            &k,
            Edit::Models((0..501).map(|i| format!("p/{i}")).collect())
        )
        .is_err()
    );
}

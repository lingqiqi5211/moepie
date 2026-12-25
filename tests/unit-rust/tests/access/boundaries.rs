//! Names shared by a provider and a found group, short secrets, damaged files.
use super::*;
use moepie_core::fs_store::FileLock;
use std::time::Instant;

fn models(s: &KeyStore, k: &Credential, ids: &[&str]) -> Identity {
    edit(s, k, Edit::Models(strings(ids))).unwrap();
    who(s, k)
}

#[test]
fn a_provider_called_auto_keeps_its_own_ids() {
    let (_h, s, k) = setup();
    let g = Snapshot::build(
        groups::inputs(
            ["auto", "a", "b"]
                .map(|id| groups::provider(id, &["x"]))
                .into(),
            Preferences::default(),
        ),
        Config::default(),
    );
    let (auto, ms) = g.find("group/auto-x").unwrap();
    assert_eq!(auto.spelled, "x");
    assert_eq!(groups::paths(ms), ["auto/x", "a/x", "b/x"]);
    for id in ["auto/x", "auto/*"] {
        let w = models(&s, &k, &[id]);
        assert!(w.allows_model(&g, "auto", "x"), "{id}");
        assert!(!w.names_group(&g, auto), "{id}");
        assert!(!w.allows_group(&g, auto, ms), "{id}");
        for m in ms {
            assert_eq!(
                w.allows_candidate(&g, Some(auto), m, ""),
                m.provider == "auto",
                "{id} {}",
                m.provider
            );
        }
    }
    for id in ["group/auto-x", "group/*"] {
        let w = models(&s, &k, &[id]);
        assert!(w.allows_group(&g, auto, ms), "{id}");
        assert!(!w.allows_model(&g, "auto", "x"), "{id}");
    }
}

#[test]
fn a_found_group_is_one_group_by_either_name() {
    let (_h, s, k) = setup();
    let g = groups::snap(json!({"groups":[{"id":"outer","members":["auto/x","b/z"]}]}));
    let (outer, ms) = g.find("group/outer").unwrap();
    assert_eq!(groups::paths(ms), ["a/x", "b/x", "b/z"]);
    assert_eq!(ms[0].path, ["auto/x", "a/x"]);
    for id in ["group/auto-x", "group/auto-*", "auto/x", "auto/*"] {
        let w = models(&s, &k, &[id]);
        assert!(w.allows_member(&g, &ms[0]), "{id}");
        assert!(w.allows_member(&g, &ms[1]), "{id}");
        assert!(!w.allows_member(&g, &ms[2]), "{id}");
        assert!(!w.allows_group(&g, outer, ms), "{id}");
    }
    let w = models(&s, &k, &["group/auto-x", "b/z"]);
    assert!(w.allows_group(&g, outer, ms));
    let w = models(&s, &k, &["group/auto-y"]);
    assert!(!w.allows_member(&g, &ms[0]));
}

#[test]
fn a_model_called_auto_is_not_a_group() {
    let (_h, s, k) = setup();
    let mut inputs = groups::inputs(
        vec![groups::provider("relay", &["auto/x"])],
        Preferences::default(),
    );
    inputs.defaults.fallback = strings(&["auto/x"]);
    let g = Snapshot::build(inputs, Config::default());
    let ms = g.fallbacks("relay");
    assert_eq!(groups::paths(&ms), ["relay/auto/x"]);
    assert_eq!(ms[0].path, ["auto/x"]);
    for id in ["group/auto-x", "group/*", "auto/x", "auto/*"] {
        let w = models(&s, &k, &[id]);
        assert!(!w.allows_candidate(&g, None, &ms[0], ""), "{id}");
        assert!(!w.allows_member(&g, &ms[0]), "{id}");
    }
}

#[test]
fn a_bare_model_cannot_grant_another_provider_access() {
    let (_h, s, k) = setup();
    let inputs = groups::inputs(
        vec![groups::provider("openrouter", &["openai/gpt-4"])],
        Preferences::default(),
    );
    let config = serde_json::from_value(json!({"groups":[
        {"id":"outer","members":["group/inner"]},
        {"id":"inner","members":["openai/gpt-4"]}
    ]}))
    .unwrap();
    let g = Snapshot::build(inputs, config);
    let (root, ms) = g.find("group/outer").unwrap();
    assert_eq!(groups::paths(ms), ["openrouter/openai/gpt-4"]);
    let m = &ms[0];
    assert_eq!(m.path, ["group/inner", "openai/gpt-4"]);
    for (id, allowed) in [
        ("openai/*", false),
        ("openai/gpt-4", false),
        ("openrouter/openai/gpt-4", true),
        ("group/inner", true),
        ("group/outer", true),
    ] {
        let w = models(&s, &k, &[id]);
        assert_eq!(w.allows_candidate(&g, Some(root), m, ""), allowed, "{id}");
        assert_eq!(w.allows_group(&g, root, ms), allowed, "{id}");
    }
}

#[test]
fn a_short_managed_secret_is_masked_whole() {
    let (h, s, k) = setup();
    let mut file = data(&h);
    for (secret, masked) in [
        ("sk-magpie-", "…"),
        ("sk-magpie-abc", "…"),
        ("sk-magpie-123456", "…"),
        ("sk-magpie-12345678901", "…"),
        ("sk-magpie-123456789012", "sk-magpie-…789012"),
        ("sk-magpie-key-123456", "…"),
        ("sk-magpie-key-12345678901", "…"),
        ("sk-magpie-key-123456789012", "sk-magpie-key-…789012"),
    ] {
        file["keys"][0]["secret"] = json!(secret);
        replace(&h, &file);
        assert_eq!(s.list().unwrap().keys[0].masked, masked, "{secret}");
        assert_eq!(s.check(secret, NOW).unwrap().key_id, k.key.id);
    }
}

#[test]
fn a_damaged_file_does_not_queue_its_readers() {
    let (h, s, k) = setup();
    let bad = h.path("gateway-keys.json.bad-1");
    let path = h.path("gateway-keys.json.lock");
    let lock = || FileLock::take(&path, Duration::from_secs(5)).unwrap();
    let read = || {
        let start = Instant::now();
        assert_eq!(s.check(k.secret(), NOW).unwrap_err(), Denied::Unreadable);
        assert_eq!(s.list().unwrap_err(), Error::Invalid("file"));
        assert!(start.elapsed() < Duration::from_secs(5));
    };
    fs::write(h.path(FILE_NAME), "{broken").unwrap();
    let writer = lock();
    read();
    assert!(!bad.exists());
    drop(writer);
    read();
    assert_eq!(fs::read(&bad).unwrap(), b"{broken");
    let _writer = lock();
    read();
    assert!(!h.path("gateway-keys.json.bad-2").exists());
}

#[test]
fn a_failed_copy_does_not_hide_the_damage() {
    let (h, s, _k) = setup();
    fs::write(h.path(FILE_NAME), "{broken").unwrap();
    let lock = h.path("gateway-keys.json.lock");
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    assert_eq!(s.list().unwrap_err(), Error::Invalid("file"));
    fs::remove_dir(&lock).unwrap();
    fs::create_dir(h.path("gateway-keys.json.bad-1")).unwrap();
    assert_eq!(s.list().unwrap_err(), Error::Invalid("file"));
    // A writer still has to preserve the bytes before anything else.
    assert_eq!(s.add("new", NewKey::Generated).err(), Some(Error::Backup));
}

#[test]
fn children_outlive_issuing_and_the_issuers_secret() {
    let (_h, s, k) = setup();
    let p = issuer(&s, &k);
    let child = s.issue(Some(&p), request(), NOW).unwrap();
    let w = who(&s, &child);
    edit(&s, &k, Edit::Issues(false)).unwrap();
    assert!(s.issue(Some(&p), request(), NOW).is_err());
    assert_eq!(s.refresh(&w, NOW).unwrap().key_id, child.key.id);
    s.rotate(&k.key.id, &s.list().unwrap().revision).unwrap();
    assert!(!s.still_valid(&p, NOW));
    assert!(s.still_valid(&w, NOW));
    assert_eq!(who(&s, &child).issuer.unwrap().key_id, k.key.id);
}

#[test]
fn a_move_stays_inside_the_list() {
    let (_h, s, k) = setup();
    for name in ["second", "third"] {
        s.add(name, NewKey::Generated).unwrap();
    }
    let names = || {
        let keys = s.list().unwrap().keys;
        keys.into_iter().map(|k| k.name).collect::<Vec<_>>()
    };
    assert_eq!(
        edit(&s, &k, Edit::Move(3)).unwrap_err(),
        Error::Invalid("position")
    );
    assert_eq!(names(), ["owner", "second", "third"]);
    edit(&s, &k, Edit::Move(2)).unwrap();
    assert_eq!(names(), ["second", "third", "owner"]);
}

#[test]
fn account_lists_are_checked_and_deduplicated() {
    let (_h, s, k) = setup();
    let ids: Vec<_> = (0..501).map(|i| i.to_string()).collect();
    let known: Vec<_> = ids
        .iter()
        .map(|id| AccountRef {
            provider: "a",
            id,
            label: "",
        })
        .collect();
    let all: Vec<_> = ids.iter().map(|id| format!("a/{id}")).collect();
    assert!(Accounts::resolve(&all[..500], &known).is_ok());
    assert_eq!(
        Accounts::resolve(&all, &known).err(),
        Some(Error::Invalid("scope size"))
    );
    for bad in ["plain", "/id", "a/", &format!("a/{}", "x".repeat(299))] {
        assert_eq!(
            Accounts::resolve(&strings(&[bad]), &known).err(),
            Some(Error::Invalid("scope")),
            "{bad}"
        );
    }
    edit(&s, &k, Edit::Accounts(accounts(&["a/one", "a/two"]))).unwrap();
    assert_eq!(s.replace_account("a", "one", "two").unwrap(), 1);
    assert_eq!(who(&s, &k).accounts, ["a/two"]);
}

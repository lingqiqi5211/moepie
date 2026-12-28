use super::*;
use moepie_core::accounts::codex::Checkout;

#[test]
fn forget_hides_the_secondary_generation_after_reopen_and_refused_read() {
    let h = home();
    let dir = ".codex-other";
    let local = secondary(&h, dir);
    save(&h, &local, "fresh").unwrap();
    let rows = read(&h, "logins.json");
    let id = key(rows[0]["id"].as_str().unwrap());
    let local = reopen(&h);
    let db = library(&h);
    assert_eq!(local.switch(&db, &id, NOW), Err(Error::Refused));
    local.forget(&db, &id, NOW).unwrap();
    assert_eq!(read(&h, "logins.json"), json!([]));
    let path = h.path(dir).canonicalize().unwrap();
    let removed = read(&h, "codex-homes-removed.json");
    let digest = removed[path.to_str().unwrap()].as_str().unwrap();
    assert_eq!(digest.len(), 64);
    assert!(!h.path(dir).join("auth.json").exists());
    assert_eq!(read(&h, "item"), auth("ws-one", "fresh"));

    for refused in [false, true] {
        if refused {
            fs::write(h.path("deny-read"), []).unwrap();
        }
        let gets = calls(&h, "get");
        let local = reopen(&h);
        let rows = local
            .discover(h.home(), NOW)
            .unwrap()
            .logins(&[], NOW)
            .unwrap();
        assert_eq!(calls(&h, "get"), gets + 1);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].active);
        assert!(matches!(local.checkout(&db, &id, NOW), Err(Error::Missing)));
    }
}

#[test]
fn only_clear_auto_evidence_inside_the_legacy_scan_can_start_security() {
    let h = home();
    let local = fixture(&h, "file");
    config(&h, ".codex-unbookmarked", AUTO);
    config(&h, ".codex-bad-proof", AUTO);
    config(&h, ".codex-profiles", AUTO);
    put(&h, ".codex-profiles/child", auth("ws-child", "child"));
    let cases = [
        (".codex-default", "model='fixture'"),
        (".codex-file", "cli_auth_credentials_store='file'"),
        (".codex-keyring", "cli_auth_credentials_store='keyring'"),
        (
            ".codex-secret",
            "cli_auth_credentials_store='auto'\n[features]\nsecret_auth_storage=true",
        ),
        (
            ".codex-invalid",
            "cli_auth_credentials_store='auto'\n[features]\nsecret_auth_storage='unknown'",
        ),
        ("unrelated/codex-outside", AUTO),
        (".codex-profiles/group/codex-deep", AUTO),
    ];
    let rows: Vec<_> = cases.iter().enumerate().map(|(i, (dir, settings))| {
        config(&h, dir, settings);
        json!({"id":format!("row-{i}"),"user":format!("user-{i}"),"agent":"codex","auth":auth(&format!("ws-{i}"), "saved"),"home":h.path(dir).canonicalize().unwrap()})
    }).collect();
    fs::write(h.path("logins.json"), json!(rows).to_string()).unwrap();
    let mut marks = json!({});
    let bad = h.path(".codex-bad-proof").canonicalize().unwrap();
    marks[bad.to_str().unwrap()] = json!("unconfirmed");
    fs::write(h.path("codex-homes-removed.json"), marks.to_string()).unwrap();
    fs::write(
        h.path("item"),
        auth("ws-unexpected", "unexpected").to_string(),
    )
    .unwrap();
    let view = local.discover(h.home(), NOW).unwrap();
    let rows = view.logins(&[], NOW).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].own && !rows[0].active);
    assert!(!h.path("calls").exists());
}

#[test]
fn a_bookmarked_auto_parent_does_not_hide_its_legacy_child() {
    let h = home();
    let local = fixture(&h, "file");
    let parent = ".codex-profiles";
    config(&h, parent, AUTO);
    put(&h, ".codex-profiles/child", auth("ws-child", "child"));
    let rows = json!([{"id":"parent","user":"parent","agent":"codex","auth":auth("ws-parent", "saved"),"home":h.path(parent).canonicalize().unwrap()}]);
    fs::write(h.path("logins.json"), rows.to_string()).unwrap();
    fs::write(h.path("item"), auth("ws-parent", "keychain").to_string()).unwrap();
    let view = local.discover(h.home(), NOW).unwrap();
    let local_rows = view.logins(&[], NOW).unwrap();
    assert_eq!(local_rows.len(), 2);
    assert!(local_rows.iter().all(|r| r.own && !r.active));
    assert_eq!(calls(&h, "stat"), 1);
    assert_eq!(calls(&h, "get"), 1);
    let checkout = local.checkout(&library(&h), &key("parent"), NOW).unwrap();
    assert_eq!(checkout.auth.access().0, b"keychain");
}

#[test]
fn damaged_bookmarks_and_unavailable_discovery_do_not_probe_the_secondary() {
    for settings in [None, Some("true"), Some("\"unreadable\"")] {
        let h = home();
        let local = fixture(&h, "file");
        let dir = ".codex-other";
        config(&h, dir, AUTO);
        let rows = json!([{"id":"one","user":"secondary","agent":"codex","auth":auth("ws-one", "saved"),"home":h.path(dir).canonicalize().unwrap()}]);
        fs::write(h.path("item"), auth("ws-one", "keychain").to_string()).unwrap();
        if let Some(settings) = settings {
            fs::write(h.path("logins.json"), rows.to_string()).unwrap();
            fs::write(
                h.path("settings.json"),
                format!("{{\"noAccountDiscovery\":{settings}}}"),
            )
            .unwrap();
            assert!(local.discover(h.home(), NOW).is_none());
            assert!(local.begin(h.home(), NOW).is_err());
        } else {
            fs::write(h.path("logins.json"), "{").unwrap();
            fs::write(h.path("logins.json.bak"), rows.to_string()).unwrap();
            let view = local.discover(h.home(), NOW).unwrap();
            assert!(view.present());
            assert!(view.logins(&[], NOW).unwrap().is_empty());
        }
        assert!(!h.path("calls").exists());
    }
}

#[test]
fn sessions_still_discover_an_unbookmarked_secondary_keychain() {
    let h = home();
    let dir = ".codex-other";
    let local = secondary(&h, dir);
    fs::create_dir(h.path(dir).join("sessions")).unwrap();
    save(&h, &local, "fresh").unwrap();
    assert!(!h.path(dir).join("auth.json").exists());
    fs::remove_file(h.path("logins.json")).unwrap();
    let gets = calls(&h, "get");
    let view = reopen(&h).discover(h.home(), NOW).unwrap();
    let rows = view.logins(&[], NOW).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.iter().filter(|r| r.active).count(), 1);
    assert_eq!(calls(&h, "get"), gets + 1);
}

fn rotated(checkout: &Checkout, token: &str) -> Auth {
    checkout
        .auth
        .rotated(
            &json!({"access_token":token,"refresh_token":format!("rotate-{token}")}),
            NOW,
        )
        .unwrap()
}

#[test]
fn refresh_binds_missing_or_stale_home_and_a_second_refresh_updates_the_keychain() {
    for legacy_home in [false, true] {
        let h = home();
        let dir = ".codex-other";
        secondary(&h, dir);
        let old = auth("ws-one", "old");
        fs::write(h.path("item"), old.to_string()).unwrap();
        let mut row =
            json!({"id":"one","user":"secondary","agent":"codex","auth":old,"custom":"retained"});
        if legacy_home {
            row["home"] = json!(h.path("stale"));
        }
        let other =
            r#"{ "agent":"codex", "id":"other", "user":"parked", "large":900719925474099312345 }"#;
        let rows = format!("[\n{other},\n{row}\n]\n");
        let bookmarks = h.path("logins.json");
        fs::write(&bookmarks, &rows).unwrap();
        let id = key("one");
        for (current, next) in [("old", "fresh"), ("fresh", "second")] {
            let local = reopen(&h);
            let runtime =
                Runtime::with_codex(h.home(), Arc::new(SystemClock), local.clone()).unwrap();
            let db = runtime.pin().accounts.clone().unwrap();
            let checkout = local.rotation(&db, &id, NOW).unwrap();
            assert_eq!(checkout.auth.access().0, current.as_bytes());
            checkout
                .persist(&local, &db, &rotated(&checkout, next), NOW)
                .unwrap();
            let stored = read(&h, "logins.json");
            assert_eq!(
                stored[1]["home"],
                h.path(dir).canonicalize().unwrap().to_str().unwrap()
            );
            assert_eq!(stored[1]["custom"], "retained");
            let item = read(&h, "item");
            assert_eq!(item["tokens"]["access_token"], next);
            assert_eq!(item["tokens"]["refresh_token"], format!("rotate-{next}"));
            assert_eq!(stored[1]["auth"], item);
            assert!(
                fs::read_to_string(&bookmarks)
                    .unwrap()
                    .starts_with(&format!("[\n{other},\n"))
            );
            assert!(!h.path(dir).join("auth.json").exists());
        }
        assert_eq!(calls(&h, "put"), 2);
        assert_eq!(read(&h, ".codex/auth.json"), auth("ws-main", "primary"));
    }
}

#[test]
fn a_concurrent_bookmark_change_keeps_its_home_and_the_secondary_fallback() {
    let h = home();
    let dir = ".codex-other";
    let local = secondary(&h, dir);
    let old = auth("ws-one", "old");
    let rows = json!([{"id":"one","user":"secondary","agent":"codex","auth":old}]);
    fs::write(h.path("logins.json"), rows.to_string()).unwrap();
    fs::write(h.path("item"), old.to_string()).unwrap();
    let runtime = Runtime::with_codex(h.home(), Arc::new(SystemClock), local.clone()).unwrap();
    let db = runtime.pin().accounts.clone().unwrap();
    let checkout = local.rotation(&db, &key("one"), NOW).unwrap();
    let mut competing = rows;
    competing[0]["home"] = json!(h.path("outside"));
    competing[0]["custom"] = json!("external");
    let competing = competing.to_string();
    fs::write(h.path("concurrent-bookmark"), &competing).unwrap();
    assert_eq!(
        checkout.persist(&local, &db, &rotated(&checkout, "fresh"), NOW),
        Err(Error::Recovery)
    );
    assert_eq!(
        fs::read_to_string(h.path("logins.json")).unwrap(),
        competing
    );
    assert_eq!(read(&h, ".codex-other/auth.json"), old);
    assert_eq!(read(&h, "item")["tokens"]["access_token"], "fresh");
    assert_eq!(calls(&h, "put"), 1);
    let recovered: Vec<_> = fs::read_dir(h.home())
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("codex-recovery-")
        })
        .collect();
    assert_eq!(recovered.len(), 1);
    let saved: Value = serde_json::from_slice(&fs::read(recovered[0].path()).unwrap()).unwrap();
    assert_eq!(saved, read(&h, "item"));
}

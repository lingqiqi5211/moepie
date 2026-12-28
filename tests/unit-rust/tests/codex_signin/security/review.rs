use super::*;

fn switch_fixture() -> (TestSandbox, Codex) {
    let h = home();
    let local = fixture(&h, "auto");
    put(&h, ".codex", auth("ws-one", "file"));
    let rows = json!([
        {"id":"one","user":"first","agent":"codex","auth":auth("ws-one", "older")},
        {"id":"two","user":"second","agent":"codex","auth":auth("ws-two", "target"),"on":true}
    ]);
    fs::write(h.path("logins.json"), rows.to_string()).unwrap();
    (h, local)
}

fn forget_outgoing(h: &TestSandbox, local: &Codex) {
    let db = library(h);
    local.switch(&db, &key("two"), NOW).unwrap();
    assert_eq!(read(h, "item"), auth("ws-two", "target"));
    let rows = read(h, "logins.json");
    let outgoing = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "one")
        .unwrap();
    assert_eq!(outgoing["auth"], auth("ws-one", "file"));
    local.forget(&db, &key("one"), NOW).unwrap();
    assert_eq!(read(h, "logins.json").as_array().unwrap().len(), 1);
}

#[test]
fn auto_switch_allows_the_final_forget_after_the_outgoing_seat_is_removed() {
    let (h, local) = switch_fixture();
    forget_outgoing(&h, &local);
    local.forget(&library(&h), &key("two"), NOW).unwrap();
    assert!(!h.path(".codex/auth.json").exists());
    assert!(!h.path("item").exists());
    assert_eq!(read(&h, "logins.json"), json!([]));
    assert_eq!(recovery_copies(&h).len(), 0);
}

#[test]
fn auto_switch_does_not_revive_the_removed_seat_when_the_item_cannot_be_read() {
    let (h, local) = switch_fixture();
    forget_outgoing(&h, &local);
    fs::write(h.path("deny-read"), []).unwrap();
    local.retry_keychain();
    let reads = calls(&h, "get");
    let rows = local
        .discover(h.home(), NOW)
        .unwrap()
        .logins(&[], NOW)
        .unwrap();
    assert_eq!(calls(&h, "get"), reads + 1);
    assert!(rows.is_empty());
    assert!(!h.path(".codex/auth.json").exists());
    assert_eq!(read(&h, "item"), auth("ws-two", "target"));
    assert!(local.checkout(&library(&h), &key("one"), NOW).is_err());
}

#[test]
fn auto_relogin_only_discards_the_old_file_after_the_bookmark_is_committed() {
    for commit in [true, false] {
        let h = home();
        let local = fixture(&h, "auto");
        let old = auth("ws-one", "file");
        put(&h, ".codex", old.clone());
        let competing = json!([{"agent":"codex","id":"other","user":"sibling","auth":auth("ws-two", "external")}]);
        if !commit {
            fs::write(h.path("concurrent-bookmark"), competing.to_string()).unwrap();
        }
        let result = save(&h, &local, "fresh");
        if commit {
            assert_eq!(result, Ok(()));
            assert_eq!(read(&h, "item"), auth("ws-one", "fresh"));
            assert!(!h.path(".codex/auth.json").exists());
            let saved = read(&h, "logins.json");
            assert_eq!(saved[0]["auth"]["tokens"]["access_token"], "fresh");
            let id = key(saved[0]["id"].as_str().unwrap());
            local.forget(&library(&h), &id, NOW).unwrap();
            assert!(!h.path("item").exists());
        } else {
            assert_eq!(result, Err(Error::Conflict));
            assert_eq!(read(&h, ".codex/auth.json"), old);
            assert!(!h.path("item").exists());
            assert_eq!(read(&h, "logins.json"), competing);
        }
        assert_eq!(recovery_copies(&h).len(), 0);
    }
}

#[test]
fn auto_switch_keeps_an_outside_file_changed_during_keychain_write() {
    let (h, local) = switch_fixture();
    let external = auth("ws-external", "outside");
    fs::write(h.path("replace-fallback-on-put"), external.to_string()).unwrap();
    let db = library(&h);
    assert_eq!(local.switch(&db, &key("two"), NOW), Err(Error::Conflict));
    assert_eq!(read(&h, ".codex/auth.json"), external);
    assert_eq!(read(&h, "item"), auth("ws-two", "target"));
    assert_eq!(
        db.saved("codex")
            .unwrap()
            .get(&key("one"))
            .unwrap()
            .login
            .key,
        key("one")
    );
    let rows = read(&h, "logins.json");
    assert!(
        rows.as_array()
            .unwrap()
            .iter()
            .any(|row| row["auth"] == auth("ws-one", "file"))
    );
}

#[test]
fn auto_switch_keeps_the_outgoing_file_if_its_bookmark_disappears() {
    let (h, local) = switch_fixture();
    let file = h.path(".codex/auth.json");
    let original = fs::read(&file).unwrap();
    fs::write(h.path("concurrent-bookmark"), "[]").unwrap();
    assert_eq!(
        local.switch(&library(&h), &key("two"), NOW),
        Err(Error::Conflict)
    );
    assert_eq!(fs::read(file).unwrap(), original);
    assert_eq!(read(&h, "item"), auth("ws-two", "target"));
    assert_eq!(read(&h, "logins.json"), json!([]));
}

#[test]
fn auto_switch_keeps_the_file_if_the_new_keychain_item_is_replaced() {
    let (h, local) = switch_fixture();
    let path = h.path(".codex/auth.json");
    let original = fs::read(&path).unwrap();
    let outside = auth("ws-external", "outside");
    fs::write(h.path("replace-item-on-recheck"), outside.to_string()).unwrap();
    assert_eq!(
        local.switch(&library(&h), &key("two"), NOW),
        Err(Error::Conflict)
    );
    assert_eq!(fs::read(path).unwrap(), original);
    assert_eq!(read(&h, "item"), outside);
}

#[test]
fn auto_rotation_discards_only_the_verified_old_fallback_after_persist() {
    for scenario in ["matching", "unrelated", "denied", "bookmark-changed"] {
        let h = home();
        let local = fixture(&h, "auto");
        let db = library(&h);
        let old = auth("ws-one", "current");
        let fallback = if scenario == "unrelated" {
            auth("ws-other", "outside")
        } else {
            old.clone()
        };
        put(&h, ".codex", fallback.clone());
        fs::write(h.path("item"), old.to_string()).unwrap();
        let rows = json!([{"id":"one","user":"first","agent":"codex","auth":old}]);
        fs::write(h.path("logins.json"), rows.to_string()).unwrap();
        let checkout = local.rotation(&db, &key("one"), NOW).unwrap();
        let next = checkout
            .auth
            .rotated(
                &json!({"access_token":"fresh","refresh_token":"fresh-refresh"}),
                NOW,
            )
            .unwrap();
        if scenario == "denied" {
            fs::write(h.path("deny-write"), []).unwrap();
        } else if scenario == "bookmark-changed" {
            fs::write(h.path("concurrent-bookmark"), "[]").unwrap();
        }
        let result = checkout.persist(&local, &db, &next, NOW);
        if matches!(scenario, "denied" | "bookmark-changed") {
            assert_eq!(result, Err(Error::Recovery));
            if scenario == "denied" {
                assert_eq!(read(&h, "item"), old);
                assert_eq!(read(&h, "logins.json"), rows);
            } else {
                assert_eq!(read(&h, "item")["tokens"]["refresh_token"], "fresh-refresh");
                assert_eq!(read(&h, "logins.json"), json!([]));
            }
            assert_eq!(read(&h, ".codex/auth.json"), fallback);
            let copies = recovery_copies(&h);
            assert_eq!(copies.len(), 1);
            let saved: Value = serde_json::from_slice(&fs::read(&copies[0]).unwrap()).unwrap();
            assert_eq!(saved["tokens"]["refresh_token"], "fresh-refresh");
            continue;
        }
        result.unwrap();
        let written = read(&h, "item");
        assert_eq!(written["tokens"]["refresh_token"], "fresh-refresh");
        assert_eq!(read(&h, "logins.json")[0]["auth"], written);
        if scenario == "matching" {
            assert!(!h.path(".codex/auth.json").exists());
            local.forget(&db, &key("one"), NOW).unwrap();
            assert!(!h.path("item").exists());
        } else {
            assert_eq!(local.forget(&db, &key("one"), NOW), Err(Error::Conflict));
            assert_eq!(read(&h, ".codex/auth.json"), fallback);
            assert_eq!(read(&h, "item"), written);
        }
        assert_eq!(recovery_copies(&h).len(), 0);
    }
}

fn recovery_copies(h: &TestSandbox) -> Vec<std::path::PathBuf> {
    fs::read_dir(h.home())
        .unwrap()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("codex-recovery-")
        })
        .map(|entry| entry.path())
        .collect()
}

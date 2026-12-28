use super::*;

#[test]
fn switch_still_refuses_a_home_added_after_the_initial_capture() {
    let h = home();
    let local = setup(&h, "keyring");
    let old = auth("ws-one", "old");
    write_item(&h, ".codex", &old);
    save_rows(
        &h,
        json!([stale_row(&h), {"id":"two", "user":"second", "agent":"codex", "auth":auth("ws-two", "target"), "on":true}]),
    );
    let added = auth("ws-added", "outside");
    put(&h, "concurrent-home", added.clone());
    assert_eq!(
        local.switch(&library(&h), &key("two"), NOW),
        Err(Error::Conflict)
    );
    assert_eq!(read_item(&h, ".codex"), old);
    assert_eq!(read(&h, ".codex-added/auth.json"), added);
    assert_eq!(calls(&h, "put"), 0);
}

#[test]
fn cleanup_preserves_the_fallback_when_an_empty_home_gains_a_real_item() {
    let h = home();
    let local = setup(&h, "auto");
    let old = auth("ws-one", "old");
    put(&h, ".codex", old.clone());
    save_rows(&h, json!([stale_row(&h)]));
    let added = auth("ws-outside", "outside");
    fs::write(h.path("concurrent-item"), added.to_string()).unwrap();
    fs::write(
        h.path("concurrent-item-account"),
        keychain_account(&h.path(STALE)),
    )
    .unwrap();
    assert_eq!(save(&h, &local, "fresh"), Err(Error::Recovery));
    assert_eq!(read_item(&h, STALE), added);
    assert_eq!(read(&h, ".codex/auth.json"), old);
    assert_eq!(read_item(&h, ".codex"), auth("ws-one", "fresh"));
    assert_eq!(backups(&h), 1);
}

#[test]
fn cleanup_preserves_the_fallback_when_the_committed_bookmark_is_replaced() {
    for case in ["moved", "duplicate", "damaged", "removed"] {
        let h = home();
        let local = setup(&h, "auto");
        let old = auth("ws-one", "old");
        put(&h, ".codex", old.clone());
        let mut expected = stale_row(&h);
        save_rows(&h, json!([expected]));
        expected["auth"] = auth("ws-one", "fresh");
        expected["home"] = json!("");
        let replacement = match case {
            "moved" => {
                expected["home"] = json!(h.path(STALE).canonicalize().unwrap());
                json!([expected]).to_string()
            }
            "duplicate" => {
                let mut sibling = expected.clone();
                sibling["id"] = json!("other");
                sibling["user"] = json!("duplicate");
                json!([expected, sibling]).to_string()
            }
            "damaged" => "{".into(),
            "removed" => String::new(),
            _ => unreachable!(),
        };
        if case == "removed" {
            fs::write(h.path("remove-bookmark-on-recheck"), []).unwrap();
        } else {
            fs::write(h.path("replace-bookmark-on-recheck"), &replacement).unwrap();
        }
        assert_eq!(save(&h, &local, "fresh"), Err(Error::Recovery), "{case}");
        assert_eq!(read(&h, ".codex/auth.json"), old, "{case}");
        assert_eq!(read_item(&h, ".codex"), auth("ws-one", "fresh"), "{case}");
        assert_eq!(backups(&h), 1, "{case}");
        if case == "removed" {
            assert!(!h.path("logins.json").exists());
            assert!(h.path("removed-bookmark").exists());
        } else {
            assert_eq!(
                fs::read_to_string(h.path("logins.json")).unwrap(),
                replacement
            );
        }
    }
}

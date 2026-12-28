use super::*;
use moepie_core::accounts::codex::{self, Auth};

const NOW: Timestamp = Timestamp::UNIX_EPOCH;

#[test]
fn api_key_profiles_leave_saved_chatgpt_available_without_being_overwritten() {
    for directory in [".codex", ".codex-other"] {
        let h = home();
        let local = local(&h);
        let db = library(&h);
        let file = h.path(directory).join("auth.json");
        put(
            &h,
            directory,
            json!({"auth_mode":"apikey","OPENAI_API_KEY":"fixture"}),
        );
        let original = fs::read(&file).unwrap();
        put(&h, "codex-third", auth("ws-live", "local"));
        let path = h.path("logins.json");
        let rows = json!([
            {"agent":"codex","id":"one","user":"first","auth":auth("ws-one", "saved")},
            {"agent":"codex","id":"two","user":"second","auth":auth("ws-two", "only"),"accessOnly":true}
        ]);
        fs::write(&path, rows.to_string()).unwrap();
        for (id, access) in [("one", b"saved".as_slice()), ("two", b"only".as_slice())] {
            assert_eq!(
                local.checkout(&db, &key(id), NOW).unwrap().auth.access().0,
                access
            );
        }
        let checked = local.rotation(&db, &key("one"), NOW).unwrap();
        let new = checked
            .auth
            .rotated(
                &json!({"access_token":"new","refresh_token":"new-refresh"}),
                NOW,
            )
            .unwrap();
        checked.persist(&local, &db, &new, NOW).unwrap();
        let imported = local
            .import_access_only(
                &db,
                auth("ws-three", "imported").to_string().as_bytes(),
                NOW,
            )
            .unwrap();
        let ticket = Ticket::add_codex(db.clone()).unwrap();
        let next = Auth::parse(auth("ws-four", "login").to_string().as_bytes()).unwrap();
        let added = local
            .begin(h.home(), NOW)
            .unwrap()
            .commit(ticket, next.connection(NOW).unwrap(), NOW, || true)
            .unwrap();
        assert_eq!(
            local
                .checkout(&db, &added.key, NOW)
                .unwrap()
                .auth
                .access()
                .0,
            b"login"
        );
        local.forget(&db, &imported, NOW).unwrap();
        assert_eq!(fs::read(&file).unwrap(), original);
        if directory == ".codex" {
            let bookmarks = fs::read(path).unwrap();
            assert!(local.switch(&db, &key("one"), NOW).is_err());
            assert_eq!(fs::read(h.path("logins.json")).unwrap(), bookmarks);
        } else {
            local.switch(&db, &key("one"), NOW).unwrap();
            assert_eq!(
                read(&h, ".codex/auth.json")["tokens"]["refresh_token"],
                "new-refresh"
            );
        }
        assert_eq!(fs::read(file).unwrap(), original);
    }
}

#[test]
fn read_only_codex_fallback_can_be_checked_out_but_never_rotated() {
    let h = home();
    let local = local(&h);
    let db = library(&h);
    put(&h, ".codex", auth("ws-one", "fallback"));
    put(&h, ".codex-other", auth("ws-other", "unrelated"));
    fs::write(
        h.path(".codex/config.toml"),
        "cli_auth_credentials_store='auto'\n[features]\nsecret_auth_storage=true",
    )
    .unwrap();
    fs::write(
        h.path(".codex-other/config.toml"),
        "cli_auth_credentials_store='ephemeral'",
    )
    .unwrap();
    let auth_file = h.path(".codex/auth.json");
    let original = fs::read(&auth_file).unwrap();
    let rows = json!([
        {"agent":"codex","id":"one","user":"first","auth":auth("ws-one", "bookmark")},
        {"agent":"codex","id":"two","user":"second","auth":auth("ws-two", "only"),"accessOnly":true},
        {"agent":"codex","id":"three","user":"third","auth":auth("ws-three", "saved")}
    ]).to_string();
    let bookmarks = h.path("logins.json");
    fs::write(&bookmarks, &rows).unwrap();
    for (id, access) in [
        ("one", b"fallback".as_slice()),
        ("two", b"only".as_slice()),
        ("three", b"saved".as_slice()),
    ] {
        assert_eq!(
            local.checkout(&db, &key(id), NOW).unwrap().auth.access().0,
            access
        );
    }
    assert!(local.rotation(&db, &key("one"), NOW).is_err());
    assert!(local.rotation(&db, &key("two"), NOW).is_err());
    assert!(local.switch(&db, &key("three"), NOW).is_err());
    assert_eq!(fs::read(auth_file).unwrap(), original);
    assert_eq!(fs::read(bookmarks).unwrap(), rows.as_bytes());
}

#[test]
fn switching_away_from_a_fresh_primary_clears_only_stale_credential_refusals() {
    for (case, token) in [
        ("fresh", "fresh"),
        ("same", "old"),
        ("hidden", "fresh"),
        ("gone", "fresh"),
    ] {
        let h = home();
        let db = library(&h);
        let local = local(&h);
        providers(&h).insert(codex::provider()).unwrap();
        put(&h, ".codex", auth("ws-one", token));
        let rows = json!([
            {"id":"one","user":"first","agent":"codex","auth":auth("ws-one", "old"),"lapsed":"expired","refused":"refused","hidden":if case == "hidden" { "removed" } else { "" },"custom":true},
            {"id":"two","user":"second","agent":"codex","auth":auth("ws-two", "target"),"on":true}
        ]);
        if case == "gone" {
            let mut ready = rows.clone();
            ready[0]["lapsed"] = json!("");
            ready[0]["refused"] = json!("");
            fs::write(h.path("logins.json"), ready.to_string()).unwrap();
            let checked = local.rotation(&db, &key("one"), NOW).unwrap();
            checked.refused(&local, &db, NOW).unwrap();
        }
        fs::write(h.path("logins.json"), rows.to_string()).unwrap();
        let runtime = Runtime::with_codex(h.home(), Arc::new(SystemClock), local.clone()).unwrap();
        let db = runtime.pin().accounts.clone().unwrap();
        local.switch(&db, &key("two"), NOW).unwrap();
        let stored = read(&h, "logins.json");
        let kept = stored
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "one")
            .unwrap();
        assert_eq!(kept["custom"], true);
        assert_eq!(kept["auth"], auth("ws-one", token));
        assert_eq!(read(&h, ".codex/auth.json"), auth("ws-two", "target"));
        if case == "fresh" {
            assert_eq!(
                local
                    .checkout(&db, &key("one"), NOW)
                    .unwrap()
                    .auth
                    .access()
                    .0,
                b"fresh"
            );
            local.switch(&db, &key("one"), NOW).unwrap();
            assert_eq!(read(&h, ".codex/auth.json"), auth("ws-one", "fresh"));
        } else {
            assert!(local.checkout(&db, &key("one"), NOW).is_err());
            assert!(local.switch(&db, &key("one"), NOW).is_err());
            assert_eq!(kept["hidden"], rows[0]["hidden"]);
            if case == "same" {
                assert_eq!(kept["lapsed"], "expired");
                assert_eq!(kept["refused"], "refused");
            }
            if case == "gone" {
                assert_eq!(kept["lapsed"], "Sign in again");
                assert_eq!(kept["refused"], "refused");
            }
        }
    }
}

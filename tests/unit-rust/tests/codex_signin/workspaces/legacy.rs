//! 0.1.17 writeLogins fills in loginID before it disambiguates seat names.
use super::*;
use moepie_core::accounts::Login;

// First eight bytes of SHA-256("magpie login\ncodex\na@example.invalid · team").
const OLD: &str = "02b453bebd95d7e8";
const NAME: &str = "a@example.invalid · team";

fn fixture(ids: [&str; 2]) -> TestSandbox {
    configured(ids, None)
}
fn configured(ids: [&str; 2], restriction: Option<(&str, Value)>) -> TestSandbox {
    let h = home();
    let mut p = codex::provider();
    p.accounts.insert(
        "accountWeights".into(),
        to_raw_value(&json!({(NAME):41})).unwrap(),
    );
    if let Some((field, value)) = restriction {
        let fields = if field == "accountCaps" {
            &mut p.billing
        } else {
            &mut p.accounts
        };
        fields.insert(
            field.to_owned(),
            to_raw_value(&json!({(NAME):value})).unwrap(),
        );
    }
    providers(&h).insert(p).unwrap();
    let mut rows = json!([]);
    for (i, ws) in ["ws-one", "ws-two"].into_iter().enumerate() {
        let mut row = json!({"agent":"codex","user":BASE,"plan":"team","auth":team(ws,ws),"extra":{"keep":ws}});
        if !ids[i].is_empty() {
            row["id"] = json!(ids[i]);
        }
        rows.as_array_mut().unwrap().push(row);
    }
    fs::write(h.path("logins.json"), rows.to_string()).unwrap();
    put(&h, ".codex", team("ws-two", "ws-two"));
    h
}
fn project(h: &TestSandbox) -> Vec<Login> {
    let rt = Runtime::with_codex(h.home(), Arc::new(SystemClock), local(h)).unwrap();
    let frame = rt.pin();
    let set = &frame.generation.providers;
    let accounts = frame.accounts.as_ref().unwrap().snapshot(set, NOW).unwrap();
    let rows = &accounts.accounts["codex"];
    for row in rows {
        assert_ne!(row.login.key, key(OLD));
        assert_ne!(row.login.user, BASE);
        assert_eq!(row.weight, 1);
        assert_eq!(
            Route::choose(set.get("codex").unwrap(), Some(&row.login.user), None)
                .unwrap()
                .choice(),
            None
        );
    }
    rows.iter().map(|r| r.login.clone()).collect()
}
#[test]
fn derived_and_missing_ids_survive_removal_and_restart_without_reassigning_old_selectors() {
    for ids in [[OLD, OLD], ["", ""], [OLD, ""]] {
        for remove_active in [false, true] {
            let h = fixture(ids);
            let original = fs::read(h.path("logins.json")).unwrap();
            let settings = fs::read(h.path("v2/providers.json")).unwrap();
            let rows = project(&h);
            assert_eq!(rows.len(), 2);
            assert_ne!(rows[0].key, rows[1].key);
            assert_ne!(rows[0].user, rows[1].user);
            assert_eq!(fs::read(h.path("logins.json")).unwrap(), original);
            let removed = rows.iter().find(|r| r.active == remove_active).unwrap();
            let kept = rows.iter().find(|r| r.active != remove_active).unwrap();
            let db = library(&h);
            let local = local(&h);
            assert!(local.checkout(&db, &key(OLD), NOW).is_err());
            assert!(local.switch(&db, &key(OLD), NOW).is_err());
            assert!(local.forget(&db, &key(OLD), NOW).is_err());
            assert_eq!(fs::read(h.path("logins.json")).unwrap(), original);
            let previous = local.rotation(&db, &removed.key, NOW).unwrap();
            let late = previous
                .auth
                .rotated(
                    &json!({"access_token":"late","refresh_token":"late-r"}),
                    NOW,
                )
                .unwrap();
            local.forget(&db, &removed.key, NOW).unwrap();
            let current = project(&h);
            assert_eq!(current.len(), 1);
            assert_eq!(current[0].key, kept.key);
            assert_eq!(current[0].user, kept.user);
            assert!(current[0].active);
            let expected = if remove_active { "ws-one" } else { "ws-two" };
            let file = read(&h, "logins.json");
            assert_eq!(file[0]["extra"]["keep"], expected);
            assert_eq!(file[0]["auth"], team(expected, expected));
            assert_eq!(
                previous.persist(&local, &db, &late, NOW),
                Err(Error::Recovery)
            );
            assert!(local.checkout(&db, &key(OLD), NOW).is_err());
            assert!(local.switch(&db, &removed.key, NOW).is_err());
            assert_eq!(file, read(&h, "logins.json"));
            assert_eq!(read(&h, ".codex/auth.json"), team(expected, expected));
            assert_eq!(fs::read(h.path("v2/providers.json")).unwrap(), settings);
        }
    }
}
// Construct the expectation from the original fixture and the public IDs
// before removal. The Go reader checks every known field in the saved file.
#[tokio::test]
#[ignore = "requires the offline 0.1.17 reader"]
async fn survivor_legacy_readback() {
    let oracle = std::env::var_os("MOEPIE_ACCOUNT_ORACLE").unwrap();
    for ids in [[OLD, OLD], ["", ""], [OLD, ""]] {
        for active in [true, false] {
            let h = fixture(ids);
            let rows = project(&h);
            let removed = rows.iter().find(|r| r.active == active).unwrap();
            let kept = rows.iter().find(|r| r.active != active).unwrap();
            let mut expected = read(&h, "logins.json")[usize::from(!active)].clone();
            expected["id"] = json!(kept.key.id);
            expected["user"] = json!(kept.user);
            local(&h).forget(&library(&h), &removed.key, NOW).unwrap();
            let cases = json!([{"Before":[expected],"After":h.path("logins.json")}]);
            fs::write(h.path("cases.json"), cases.to_string()).unwrap();
            let output = h
                .command(&oracle)
                .arg("cases.json")
                .output(std::time::Duration::from_secs(30))
                .await
                .unwrap();
            assert!(output.status.success());
            let result: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(result[0][0][0], kept.key.id);
            assert_eq!(result[0][0][1], kept.user);
        }
    }
}
#[test]
fn switch_and_renew_keep_the_same_two_legacy_seats() {
    for ids in [[OLD, OLD], ["", ""]] {
        let h = fixture(ids);
        let local = local(&h);
        let db = library(&h);
        let original = project(&h);
        let next = original.iter().find(|r| !r.active).unwrap();
        let old = original.iter().find(|r| r.active).unwrap();
        let checked = local.rotation(&db, &next.key, NOW).unwrap();
        let fresh = checked
            .auth
            .rotated(&json!({"access_token":"new","refresh_token":"new-r"}), NOW)
            .unwrap();
        let before = fs::read_to_string(h.path("logins.json")).unwrap();
        let untouched =
            serde_json::from_str::<Vec<&serde_json::value::RawValue>>(&before).unwrap()[1].get();
        checked.persist(&local, &db, &fresh, NOW).unwrap();
        assert!(
            fs::read_to_string(h.path("logins.json"))
                .unwrap()
                .contains(untouched)
        );
        assert_eq!(read(&h, "logins.json")[0]["user"], BASE);
        assert_eq!(read(&h, ".codex/auth.json"), team("ws-two", "ws-two"));
        local.switch(&db, &next.key, NOW).unwrap();
        assert_eq!(
            read(&h, ".codex/auth.json")["tokens"]["access_token"],
            "new"
        );
        assert!(
            project(&h)
                .iter()
                .any(|row| row.active && row.key == next.key && row.user == next.user)
        );
        local.switch(&db, &old.key, NOW).unwrap();
        assert_eq!(read(&h, ".codex/auth.json"), team("ws-two", "ws-two"));
        assert!(
            project(&h)
                .iter()
                .any(|row| row.active && row.key == old.key && row.user == old.user)
        );
    }
}
#[test]
fn ambiguous_limits_and_proxies_cannot_be_lost_during_a_split() {
    for restriction in [
        ("accountModels", json!(["restricted"])),
        ("accountCaps", json!(50)),
        ("accountProxies", json!("direct")),
        ("accountModes", json!("switch")),
    ] {
        let h = configured([OLD, OLD], Some(restriction));
        let original = fs::read(h.path("logins.json")).unwrap();
        let p = fs::read(h.path("v2/providers.json")).unwrap();
        let rt = Runtime::with_codex(h.home(), Arc::new(SystemClock), local(&h)).unwrap();
        let frame = rt.pin();
        let state = frame
            .accounts
            .as_ref()
            .unwrap()
            .snapshot(&frame.generation.providers, NOW)
            .unwrap();
        assert!(state.unavailable.contains("codex"));
        assert!(!state.accounts.contains_key("codex"));
        let db = library(&h);
        let known = fixture([OLD, OLD]);
        let target = project(&known).into_iter().find(|l| !l.active).unwrap().key;
        let local = local(&h);
        assert!(local.checkout(&db, &target, NOW).is_err());
        assert!(local.switch(&db, &target, NOW).is_err());
        assert!(local.forget(&db, &target, NOW).is_err());
        assert_eq!(fs::read(h.path("logins.json")).unwrap(), original);
        assert_eq!(fs::read(h.path("v2/providers.json")).unwrap(), p);
        assert_eq!(read(&h, ".codex/auth.json"), team("ws-two", "ws-two"));
    }
}
#[test]
fn colliding_prefixes_keep_their_identity_across_order_changes() {
    let h = fixture([OLD, OLD]);
    let mut rows = read(&h, "logins.json");
    rows[0]["auth"] = team("shared08-first", "first");
    rows[1]["auth"] = team("shared08-second", "second");
    put(&h, ".codex", rows[0]["auth"].clone());
    fs::write(h.path("logins.json"), rows.to_string()).unwrap();
    let active = |h: &TestSandbox| project(h).into_iter().find(|r| r.active).unwrap();
    let first = active(&h);
    rows.as_array_mut().unwrap().reverse();
    fs::write(h.path("logins.json"), rows.to_string()).unwrap();
    let again = active(&h);
    assert_eq!(again.key, first.key);
    assert_eq!(again.user, first.user);
    let unrelated = auth("ws-unrelated", "different");
    let id = local(&h)
        .import_access_only(&library(&h), unrelated.to_string().as_bytes(), NOW)
        .unwrap();
    assert_ne!(id, key(OLD));
    let after = fs::read_to_string(h.path("logins.json")).unwrap();
    for row in rows.as_array().unwrap() {
        assert!(after.contains(&row.to_string()));
    }
}
#[test]
fn explicit_duplicate_ids_or_unproven_workspaces_are_never_repaired_by_guessing() {
    for case in [
        "explicit",
        "incomplete",
        "same",
        "different-name",
        "third-id",
        "mixed-owners",
    ] {
        let ids = if case == "explicit" {
            ["chosen", "chosen"]
        } else {
            [OLD, OLD]
        };
        let h = fixture(ids);
        let mut rows = read(&h, "logins.json");
        match case {
            "incomplete" => rows[0]["auth"]["tokens"]["account_id"] = Value::Null,
            "same" => rows[0]["auth"] = team("ws-two", "other"),
            "different-name" => rows[0]["user"] = json!("different"),
            "third-id" | "mixed-owners" => {
                // In the mixed case, the count of old IDs still equals the
                // group size. Membership must also be checked row by row.
                if case == "mixed-owners" {
                    rows[1]["id"] = json!("chosen");
                }
                rows.as_array_mut().unwrap().push(json!({"agent":"codex","id":OLD,"user":"unrelated","auth":team("ws-third","third")}));
            }
            _ => (),
        }
        fs::write(h.path("logins.json"), rows.to_string()).unwrap();
        let db = library(&h);
        let local = local(&h);
        let old = key(ids[0]);
        assert!(local.checkout(&db, &old, NOW).is_err());
        assert!(local.switch(&db, &old, NOW).is_err());
        assert!(local.forget(&db, &old, NOW).is_err());
        assert_eq!(read(&h, "logins.json"), rows);
        assert_eq!(read(&h, ".codex/auth.json"), team("ws-two", "ws-two"));
    }
}

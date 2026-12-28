use super::*;
#[path = "secondary_auto_boundaries.rs"]
mod boundaries;

fn config(h: &TestSandbox, dir: &str, contents: &str) {
    fs::create_dir_all(h.path(dir)).unwrap();
    fs::write(h.path(dir).join("config.toml"), contents).unwrap();
}

const AUTO: &str = "cli_auth_credentials_store='auto'\n[features]\nsecret_auth_storage=false";

fn secondary(h: &TestSandbox, dir: &str) -> Codex {
    let local = fixture(h, "file");
    put(h, ".codex", auth("ws-main", "primary"));
    config(h, dir, AUTO);
    put(h, dir, auth("ws-one", "old"));
    local
}

fn reopen(h: &TestSandbox) -> Codex {
    let backend = Security::fixture(
        &h.path("security"),
        Duration::from_secs(5),
        Duration::from_secs(3),
    )
    .unwrap();
    Codex::isolated(h.home(), h.path(".codex"), Some(backend))
}

fn assert_reopened(h: &TestSandbox, dir: &str, key: &AccountKey) {
    assert!(!h.path(dir).join("auth.json").exists());
    assert_eq!(read(h, "item")["tokens"]["access_token"], "fresh");
    assert_eq!(
        read(h, "logins.json")[0]["home"],
        h.path(dir).canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(read(h, "logins.json")[0]["auth"], read(h, "item"));
    let local = reopen(h);
    let db = library(h);
    let checkout = local.checkout(&db, key, NOW).map(|out| out.auth.access().0);
    let rotation = local.rotation(&db, key, NOW).map(|out| out.auth.access().0);
    assert_eq!(
        (checkout, rotation),
        (Ok(b"fresh".to_vec()), Ok(b"fresh".to_vec()))
    );
}

#[test]
fn fallback_cleanup_after_relogin_keeps_the_secondary_checkout_and_rotation() {
    let h = home();
    let dir = ".codex-other";
    let local = secondary(&h, dir);
    assert!(!h.path(dir).join("sessions").exists());
    save(&h, &local, "fresh").unwrap();
    let rows = read(&h, "logins.json");
    assert_reopened(&h, dir, &key(rows[0]["id"].as_str().unwrap()));
    assert_eq!(read(&h, ".codex/auth.json"), auth("ws-main", "primary"));
}

#[test]
fn matching_fallback_cleanup_after_refresh_keeps_the_secondary_checkout_and_rotation() {
    let h = home();
    let dir = ".codex-profiles/work";
    let local = secondary(&h, dir);
    config(&h, ".codex-profiles", AUTO);
    assert!(!h.path(dir).join("sessions").exists());
    let old = auth("ws-one", "old");
    fs::write(h.path("item"), old.to_string()).unwrap();
    let rows = json!([{"id":"one","user":"secondary","agent":"codex","auth":old,"home":h.path(dir).canonicalize().unwrap()}]);
    fs::write(h.path("logins.json"), rows.to_string()).unwrap();
    let db = library(&h);
    let id = key("one");
    let checkout = local.rotation(&db, &id, NOW).unwrap();
    assert_eq!(checkout.auth.access().0, b"old");
    let next = checkout
        .auth
        .rotated(
            &json!({"access_token":"fresh","refresh_token":"fresh-rotation"}),
            NOW,
        )
        .unwrap();
    checkout.persist(&local, &db, &next, NOW).unwrap();
    assert_reopened(&h, dir, &id);
    assert_eq!(
        read(&h, "item")["tokens"]["refresh_token"],
        "fresh-rotation"
    );
}

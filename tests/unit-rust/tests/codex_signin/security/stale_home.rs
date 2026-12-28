use super::*;
use moepie_core::accounts::codex::Checkout;
#[path = "stale_home_conflicts.rs"]
mod conflicts;

const STALE: &str = ".codex-stale";
const OTHER: &str = ".codex-other";
const DEADLINE: &str = "2026-12-31T00:00:00Z";

fn auto(h: &TestSandbox, dir: &str) {
    fs::create_dir_all(h.path(dir)).unwrap();
    fs::write(
        h.path(dir).join("config.toml"),
        "cli_auth_credentials_store='auto'",
    )
    .unwrap();
}

fn setup(h: &TestSandbox, primary: &str) -> Codex {
    let local = fixture(h, primary);
    fs::create_dir(h.path("items")).unwrap();
    auto(h, STALE);
    local
}

fn item_file(h: &TestSandbox, dir: &str) -> std::path::PathBuf {
    h.path("items").join(keychain_account(&h.path(dir)))
}

fn write_item(h: &TestSandbox, dir: &str, item: &Value) {
    fs::write(item_file(h, dir), item.to_string()).unwrap();
}

fn read_item(h: &TestSandbox, dir: &str) -> Value {
    serde_json::from_slice(&fs::read(item_file(h, dir)).unwrap()).unwrap()
}

fn stale_row(h: &TestSandbox) -> Value {
    json!({
        "id":"one", "user":"first", "agent":"codex", "auth":auth("ws-one", "old"),
        "home":h.path(STALE).canonicalize().unwrap(), "on":false, "paused":true,
        "offUntil":DEADLINE
    })
}

fn assert_empty_stale_home(h: &TestSandbox) {
    assert!(!h.path(STALE).join("auth.json").exists());
    assert!(!h.path(STALE).join("sessions").exists());
    assert!(!item_file(h, STALE).exists());
}

fn save_rows(h: &TestSandbox, rows: Value) {
    fs::write(h.path("logins.json"), rows.to_string()).unwrap();
}

fn row(h: &TestSandbox, id: &str) -> Value {
    read(h, "logins.json")
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
        .unwrap()
        .clone()
}

fn backups(h: &TestSandbox) -> usize {
    fs::read_dir(h.home())
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("codex-recovery-")
        })
        .count()
}

#[test]
fn switch_does_not_treat_its_own_home_update_as_an_external_directory_change() {
    let h = home();
    let local = setup(&h, "keyring");
    write_item(&h, ".codex", &auth("ws-one", "old"));
    save_rows(
        &h,
        json!([
            stale_row(&h),
            {"id":"two", "user":"second", "agent":"codex", "auth":auth("ws-two", "target"), "on":true}
        ]),
    );
    assert_empty_stale_home(&h);
    let result = local.switch(&library(&h), &key("two"), NOW);
    let outgoing = row(&h, "one");
    assert_eq!(
        (
            result,
            outgoing["on"].clone(),
            outgoing["paused"].clone(),
            read_item(&h, ".codex")
        ),
        (Ok(()), json!(true), json!(false), auth("ws-two", "target"))
    );
    assert_eq!(outgoing["home"], "");
    assert_empty_stale_home(&h);
}

#[test]
fn switch_write_refusal_restores_the_outgoing_login_state_after_its_home_update() {
    let h = home();
    let local = setup(&h, "keyring");
    write_item(&h, ".codex", &auth("ws-one", "old"));
    save_rows(
        &h,
        json!([
            stale_row(&h),
            {"id":"two", "user":"second", "agent":"codex", "auth":auth("ws-two", "target"), "on":true}
        ]),
    );
    fs::write(h.path("deny-write"), []).unwrap();
    let result = local.switch(&library(&h), &key("two"), NOW);
    let outgoing = row(&h, "one");
    assert_eq!(
        (
            result,
            outgoing["on"].clone(),
            outgoing["paused"].clone(),
            outgoing["offUntil"].clone()
        ),
        (
            Err(Error::Storage),
            json!(false),
            json!(true),
            json!(DEADLINE)
        )
    );
    assert_eq!(read_item(&h, ".codex"), auth("ws-one", "old"));
    assert_eq!(calls(&h, "put"), 1);
    assert_empty_stale_home(&h);
}

#[test]
fn relogin_retires_the_old_primary_file_when_its_bookmark_clears_a_stale_home() {
    let h = home();
    let local = setup(&h, "auto");
    put(&h, ".codex", auth("ws-one", "old"));
    save_rows(&h, json!([stale_row(&h)]));
    let result = save(&h, &local, "fresh");
    assert_eq!(read_item(&h, ".codex"), auth("ws-one", "fresh"));
    assert_eq!(row(&h, "one")["home"], "");
    assert_empty_stale_home(&h);
    assert_eq!(
        (result, h.path(".codex/auth.json").exists(), backups(&h)),
        (Ok(()), false, 0)
    );
}

fn rotated(checkout: &Checkout) -> Auth {
    checkout
        .auth
        .rotated(
            &json!({"access_token":"fresh", "refresh_token":"rotate-fresh"}),
            NOW,
        )
        .unwrap()
}

#[test]
fn rotation_retires_the_old_secondary_file_when_its_bookmark_corrects_a_stale_home() {
    let h = home();
    let local = setup(&h, "file");
    auto(&h, OTHER);
    let old = auth("ws-one", "old");
    put(&h, OTHER, old.clone());
    write_item(&h, OTHER, &old);
    save_rows(&h, json!([stale_row(&h)]));
    let db = library(&h);
    let checkout = local.rotation(&db, &key("one"), NOW).unwrap();
    let result = checkout.persist(&local, &db, &rotated(&checkout), NOW);
    assert_eq!(read_item(&h, OTHER)["tokens"]["access_token"], "fresh");
    assert_eq!(
        row(&h, "one")["home"],
        h.path(OTHER).canonicalize().unwrap().to_str().unwrap()
    );
    assert_empty_stale_home(&h);
    assert_eq!(
        (
            result,
            h.path(OTHER).join("auth.json").exists(),
            backups(&h)
        ),
        (Ok(()), false, 0)
    );
}

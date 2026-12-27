use super::accounts::{get, key, put, row, setup};
use moepie_core::accounts::{Error, claude::account_dir};
use serde_json::json;
use std::fs;

#[tokio::test]
async fn removal_switches_first_then_allows_a_new_login_of_the_removed_seat() {
    for (b_paused, c_lapsed, expected) in
        [(false, false, "b"), (true, false, "c"), (true, true, "b")]
    {
        let (tmp, h) = setup();
        let root = tmp.path();
        let mut b = row("b");
        b["paused"] = b_paused.into();
        let mut c = row("c");
        if c_lapsed {
            c["lapsed"] = "expired".into();
        }
        let path = root.join("logins.json");
        put(&path, &json!([row("a"), b, c]));
        let home = root.join("home");
        put(home.join(".credentials.json"), &row("a")["auth"]);
        put(
            home.join(".claude.json"),
            &json!({"oauthAccount":row("a")["profile"]}),
        );
        h.forget(&key("a")).await.unwrap();
        assert_eq!(get(home.join(".credentials.json")), row(expected)["auth"]);
        assert_eq!(
            get(home.join(".claude.json"))["oauthAccount"],
            row(expected)["profile"]
        );
        let rows = get(&path);
        assert_eq!(rows.as_array().unwrap().len(), 2);
        assert!(rows.as_array().unwrap().iter().all(|r| r["id"] != "a"));
        let mut renewed = row("a")["auth"].clone();
        renewed["claudeAiOauth"]["accessToken"] = "synthetic-again".into();
        put(home.join(".credentials.json"), &renewed);
        put(
            home.join(".claude.json"),
            &json!({"oauthAccount":row("a")["profile"]}),
        );
        h.discover().await.unwrap();
        let rows = get(&path);
        assert_eq!(rows.as_array().unwrap().len(), 3);
        assert!(
            rows.as_array()
                .unwrap()
                .iter()
                .any(|r| r["auth"] == renewed)
        );
    }
}

#[tokio::test]
async fn last_active_and_failed_successor_are_never_removed() {
    let (tmp, h) = setup();
    let root = tmp.path();
    let path = root.join("logins.json");
    let home = root.join("home");
    let auth = home.join(".credentials.json");
    put(&auth, &row("a")["auth"]);
    put(
        home.join(".claude.json"),
        &json!({"oauthAccount":row("a")["profile"]}),
    );
    let original = fs::read(&auth).unwrap();
    put(&path, &json!([row("a")]));
    let before = fs::read(&path).unwrap();
    assert_eq!(h.forget(&key("a")).await, Err(Error::Unavailable));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read(&auth).unwrap(), original);
    h.setup_token("sk-ant-oat-test-only").unwrap();
    let before = fs::read(&path).unwrap();
    assert_eq!(h.forget(&key("a")).await, Err(Error::Unavailable));
    assert_eq!(fs::read(&path).unwrap(), before);
    let dir = account_dir(root, "me@example.invalid · b");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(".credentials.json"), b"{").unwrap();
    put(&path, &json!([row("a"), row("b")]));
    let before = fs::read(&path).unwrap();
    assert_eq!(h.forget(&key("a")).await, Err(Error::InvalidData));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read(&auth).unwrap(), original);
    assert_eq!(fs::read(dir.join(".credentials.json")).unwrap(), b"{");
}

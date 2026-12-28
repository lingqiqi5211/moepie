#[cfg(unix)]
use moepie_core::accounts::claude::directory_service;
use moepie_core::{
    accounts::{
        AccountKey, Error, Library, Source,
        claude::{Claude, Link, Location, Purpose, Security, View, account_dir},
    },
    clock::SystemClock,
};
use serde_json::{Value, json};
#[cfg(unix)]
use std::path::PathBuf;
use std::{fs, path::Path, sync::Arc};

pub fn key(id: &str) -> AccountKey {
    AccountKey {
        provider: "claude".into(),
        id: id.into(),
    }
}
fn auth(label: &str, expiry: u64) -> Value {
    json!({"claudeAiOauth":{"accessToken":format!("test-{label}"),"refreshToken":format!("synthetic-{label}"),"expiresAt":expiry,"subscriptionType":"pro"}})
}
pub fn row(id: &str) -> Value {
    let team = id != "a";
    let user = if team {
        format!("me@example.invalid · {id}")
    } else {
        "me@example.invalid".into()
    };
    let mut auth = auth(id, 100);
    let plan = if team { "team" } else { "pro" };
    auth["claudeAiOauth"]["subscriptionType"] = plan.into();
    json!({"id":id,"user":user,"agent":"claude","on":true,"plan":plan,"auth":auth,"profile":{"accountUuid":"same","organizationUuid":id,"emailAddress":"me@example.invalid","organizationName":id}})
}
pub fn put(path: impl AsRef<Path>, data: &Value) {
    fs::write(path, serde_json::to_vec(data).unwrap()).unwrap();
}
pub fn get(path: impl AsRef<Path>) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
pub fn host(root: &Path, security: Option<Security>) -> Claude {
    let library = Arc::new(
        Library::new(root, Arc::new(SystemClock), vec![Arc::new(View::default())]).unwrap(),
    );
    Claude::new(
        library,
        Location::home(root, Some(&root.join("home")), security).unwrap(),
        Arc::new(SystemClock),
    )
    .unwrap()
}
pub fn setup() -> (tempfile::TempDir, Claude) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("home")).unwrap();
    put(
        root.join("logins.json"),
        &json!([row("a"), row("b"), row("c")]),
    );
    let claude = host(root, None);
    (temp, claude)
}
fn home(root: &Path, id: &str) {
    let data = row(id);
    put(root.join("home/.credentials.json"), &data["auth"]);
    put(
        root.join("home/.claude.json"),
        &json!({"oauthAccount":data["profile"],"keep":789}),
    );
}
fn saved(root: &Path, id: &str) -> Value {
    get(root.join("logins.json"))
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == id)
        .unwrap()
        .clone()
}

#[tokio::test]
async fn personal_and_two_organizations_drain_refresh_and_switch() {
    let (tmp, h) = setup();
    let root = tmp.path();
    home(root, "a");
    assert_eq!(h.discover().await.unwrap().provider(), "claude");
    let run = h.prepare_run(&key("b"), Purpose::Usage).await.unwrap();
    assert!(!run.active());
    assert_eq!(run.directory(), account_dir(root, "me@example.invalid · b"));
    let mut handovers = h.handovers();
    let other = h.clone();
    let switch = tokio::spawn(async move { other.switch(&key("b")).await });
    assert_eq!(handovers.recv().await.unwrap(), key("b"));
    assert!(!switch.is_finished());
    let mut fresh = auth("renewed-b", 250);
    fresh["claudeAiOauth"]["subscriptionType"] = "team".into();
    put(run.directory().join(".credentials.json"), &fresh);
    put(root.join("home/.credentials.json"), &auth("renewed-a", 300));
    run.finish(false).await.unwrap();
    switch.await.unwrap().unwrap();
    assert_eq!(saved(root, "a")["auth"], auth("renewed-a", 300));
    assert_eq!(get(root.join("home/.credentials.json")), fresh);
    assert_eq!(get(root.join("home/.claude.json"))["keep"], 789);
    assert_eq!(saved(root, "c")["auth"], row("c")["auth"]);
    assert!(root.join("logins.json.bak").is_file());
    assert!(
        !account_dir(root, "me@example.invalid · b")
            .join(".credentials.json")
            .exists()
    );
}

#[tokio::test]
async fn no_rollback_on_old_directory_or_changed_owner() {
    let (tmp, h) = setup();
    let root = tmp.path();
    let dir = account_dir(root, "me@example.invalid");
    fs::create_dir_all(&dir).unwrap();
    put(dir.join(".credentials.json"), &auth("old", 42));
    let run = h.prepare_run(&key("a"), Purpose::Reply).await.unwrap();
    assert_eq!(get(dir.join(".credentials.json")), row("a")["auth"]);
    put(
        dir.join(".claude.json"),
        &json!({"oauthAccount":row("c")["profile"]}),
    );
    assert_eq!(run.finish(false).await, Err(Error::Conflict));
    assert_eq!(h.switch(&key("a")).await, Err(Error::Conflict));
    assert!(!root.join("home/.credentials.json").exists());
}

#[tokio::test]
async fn activation_respects_signed_out_and_changed_home() {
    let (tmp, h) = setup();
    let root = tmp.path();
    let path = root.join("logins.json");
    put(&path, &json!([]));
    let first = h.prepare_activation().await.unwrap();
    put(&path, &json!([row("a")]));
    first.activate(&key("a")).await.unwrap();
    let same = h.prepare_activation().await.unwrap();
    fs::remove_file(root.join("home/.credentials.json")).unwrap();
    assert_eq!(same.activate(&key("a")).await, Err(Error::Conflict));
    let next = h.prepare_activation().await.unwrap();
    put(&path, &json!([row("a"), row("b")]));
    next.activate(&key("b")).await.unwrap();
    assert!(!root.join("home/.credentials.json").exists());
    h.forget(&key("b")).await.unwrap();
    h.forget(&key("a")).await.unwrap();
    assert_eq!(get(&path), json!([]));
}

#[tokio::test]
async fn setup_tokens_are_reply_only_and_discovery_can_be_disabled() {
    let (tmp, h) = setup();
    let root = tmp.path();
    let token = h
        .setup_token("CLAUDE_CODE_OAUTH_TOKEN='sk-ant-oat-test'")
        .unwrap();
    assert_eq!(token, h.setup_token("sk-ant-oat-test").unwrap());
    assert!(h.setup_token("sk-ant-api-test").is_err());
    assert_eq!(h.switch(&token).await, Err(Error::Unavailable));
    for p in [Purpose::WarmUp, Purpose::Usage] {
        assert!(h.prepare_run(&token, p).await.is_err());
    }
    let run = h.prepare_run(&token, Purpose::Reply).await.unwrap();
    assert!(!run.directory().join(".credentials.json").exists());
    run.finish(true).await.unwrap();
    assert!(h.prepare_run(&token, Purpose::Reply).await.is_err());
    let bytes = fs::read(root.join("logins.json")).unwrap();
    put(
        root.join("settings.json"),
        &json!({"noAccountDiscovery":true}),
    );
    assert!(matches!(h.discover().await, Err(Error::DiscoveryOff)));
    assert_eq!(h.switch(&key("a")).await, Err(Error::DiscoveryOff));
    assert_eq!(fs::read(root.join("logins.json")).unwrap(), bytes);
}

#[test]
fn link_does_not_accept_another_redirect_or_state() {
    let base = "https://claude.com/cai/oauth/authorize?code=true&state=test&redirect_uri=";
    let link = Link::parse(&format!("{base}http://localhost:45678/callback"), true).unwrap();
    assert_eq!(
        link.paste("http://localhost:45678/callback?code=sample&state=test")
            .unwrap(),
        "sample#test\n"
    );
    for bad in [
        "sample#another",
        "http://localhost:45678/callback?code=x&state=test&state=test",
        "http://localhost:45679/callback?code=x&state=test",
        "http://localhost:45678/wrong?code=x&state=test",
        "x\nfoo#test",
    ] {
        assert!(link.paste(bad).is_err());
    }
    for bad in [
        "https://example.invalid/oauth/code/callback",
        "https://platform.claude.com:1234/oauth/code/callback",
        "https://platform.claude.com/oauth/code/other",
    ] {
        assert!(Link::parse(&format!("{base}{bad}"), false).is_err());
    }
}

#[cfg(unix)]
pub fn executable(root: &Path, name: &str, script: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = root.join(name);
    fs::write(&path, format!("#!/bin/sh\nset -eu\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[tokio::test]
#[cfg(unix)]
async fn fake_keychain_missing_denied_hex_and_write_failure() {
    let (tmp, _) = setup();
    let root = tmp.path();
    let bin = executable(
        root,
        "security",
        r#"
d=${0%/*}
[ "$2" = -s ] && [ "$4" = -a ] && [ "$5" = synthetic ] || exit 7
printf '%s\n' "$3" >> "$d/services"
case "$1" in
 find-generic-password) [ ! -f "$d/denied" ] || exit 36; [ -f "$d/$3" ] || exit 44; cat "$d/$3";;
 add-generic-password) exit 8;;
 delete-generic-password) exit 44;;
 *) exit 1;;
esac"#,
    );
    let h = host(root, Some(Security::new(bin, "synthetic")));
    let bytes = fs::read(root.join("logins.json")).unwrap();
    assert_eq!(h.switch(&key("a")).await, Err(Error::Write));
    assert!(!root.join("home/.claude.json").exists());
    assert_eq!(fs::read(root.join("logins.json")).unwrap(), bytes);
    fs::write(root.join("denied"), []).unwrap();
    assert!(matches!(h.discover().await, Err(Error::Read)));
    fs::remove_file(root.join("denied")).unwrap();
    let service = directory_service(root.join("home").to_str().unwrap());
    let encoded: String = row("a")["auth"]
        .to_string()
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect();
    fs::write(root.join(&service), encoded).unwrap();
    put(
        root.join("home/.claude.json"),
        &json!({"oauthAccount":row("a")["profile"]}),
    );
    h.discover().await.unwrap();
    let run = h.prepare_run(&key("a"), Purpose::Usage).await.unwrap();
    assert!(run.active());
    run.finish(false).await.unwrap();
    assert!(
        fs::read_to_string(root.join("services"))
            .unwrap()
            .lines()
            .any(|s| s == service)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn profile_edit_during_keychain_write_rolls_back_only_our_credential() {
    for user_replaces_credential in [false, true] {
        let (tmp, _) = setup();
        let root = tmp.path();
        let keychain = root.join(directory_service(root.join("home").to_str().unwrap()));
        let original = row("a")["auth"].to_string();
        fs::write(&keychain, &original).unwrap();
        put(
            root.join("home/.claude.json"),
            &json!({"oauthAccount":row("a")["profile"],"model":"before"}),
        );
        let edited = format!(
            "{{ \"oauthAccount\": {}, \"model\": \"user edit\" }}\n",
            row("a")["profile"],
        );
        fs::write(root.join("next-profile"), &edited).unwrap();
        let mut renewed = row("a")["auth"].clone();
        renewed["claudeAiOauth"]["accessToken"] = "synthetic-user-rotation".into();
        if user_replaces_credential {
            fs::write(root.join("next-credential"), renewed.to_string()).unwrap();
        }
        let fake = executable(
            root,
            "security",
            r#"
root=${0%/*}
case "$1" in
 find-generic-password) [ -f "$root/$3" ] || exit 44; cat "$root/$3";;
 add-generic-password)
    printf '%s' "$8" > "$root/$3"
    if [ -f "$root/next-profile" ]; then
        mv "$root/next-profile" "$root/home/.claude.json"
    fi
    if [ -f "$root/next-credential" ]; then
        mv "$root/next-credential" "$root/$3"
    fi;;
 delete-generic-password) [ -f "$root/$3" ] || exit 44; rm "$root/$3";;
 *) exit 8;;
esac"#,
        );
        let h = host(root, Some(Security::new(fake, "synthetic")));
        assert_eq!(h.switch(&key("b")).await, Err(Error::Conflict));
        assert_eq!(
            fs::read_to_string(root.join("home/.claude.json")).unwrap(),
            edited
        );
        let expected = if user_replaces_credential {
            renewed.to_string()
        } else {
            original
        };
        assert_eq!(fs::read_to_string(keychain).unwrap(), expected);
        let run = h.prepare_run(&key("b"), Purpose::Usage).await.unwrap();
        assert!(!run.active());
        run.finish(false).await.unwrap();
    }
}

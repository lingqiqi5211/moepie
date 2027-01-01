#[cfg(unix)]
use moepie_core::accounts::claude::{Claude, Location, Security, View, directory_service};
use moepie_core::{
    accounts::{
        AccountKey, Error, Library, Source,
        claude::{Link, Purpose, account_dir},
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
#[path = "account_fixture.rs"]
mod fixture;
use fixture::auth;
pub use fixture::{host, put, row, setup};

pub fn get(path: impl AsRef<Path>) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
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
async fn older_home_credential_cannot_overwrite_saved_refresh() {
    for switch in [false, true] {
        let (tmp, h) = setup();
        let root = tmp.path();
        home(root, "a");
        let mut a = row("a");
        a["auth"] = auth("newer-a", 500);
        a["lapsed"] = "synthetic refusal".into();
        put(root.join("logins.json"), &json!([a, row("b")]));
        if switch {
            h.switch(&key("b")).await.unwrap();
            assert_eq!(get(root.join("home/.credentials.json")), row("b")["auth"]);
        } else {
            h.discover().await.unwrap();
            assert_eq!(get(root.join("home/.credentials.json")), row("a")["auth"]);
        }
        assert_eq!(saved(root, "a"), a, "switch={switch}");
    }
}

#[tokio::test]
async fn logout_lapses_only_the_credential_last_seen_at_home() {
    for newer in [false, true] {
        let (tmp, h) = setup();
        let root = tmp.path();
        home(root, "a");
        let mut a = row("a");
        a["seen"] = "2026-01-01T00:00:00Z".into();
        put(root.join("logins.json"), &json!([a, row("b")]));
        h.discover().await.unwrap();
        let credentials = root.join("home/.credentials.json");
        let before = fs::read(root.join("logins.json")).unwrap();
        fs::write(&credentials, b"{").unwrap();
        assert!(matches!(h.discover().await, Err(Error::InvalidData)));
        assert_eq!(fs::read(root.join("logins.json")).unwrap(), before);
        if newer {
            let mut rows = get(root.join("logins.json"));
            rows[0]["auth"] = auth("another-login-a", 500);
            put(root.join("logins.json"), &rows);
        }
        fs::remove_file(&credentials).unwrap();
        fs::remove_file(root.join("home/.claude.json")).unwrap();
        let view = h.discover().await.unwrap();
        let library =
            Arc::new(Library::new(root, Arc::new(SystemClock), vec![view.clone()]).unwrap());
        let rows = library.saved("claude").unwrap();
        let login_rows = [rows.get(&key("a")).unwrap(), rows.get(&key("b")).unwrap()];
        let projected = view
            .logins(&login_rows, moepie_core::clock::Clock::now(&SystemClock))
            .unwrap();
        let first = projected.iter().find(|login| login.first).unwrap();
        let gone = projected
            .iter()
            .find(|login| login.key == key("a"))
            .unwrap();
        assert_eq!(gone.lapsed.is_some(), !newer);
        assert_eq!(first.key, key(if newer { "a" } else { "b" }));
        assert_ne!(saved(root, "a")["held"], true);
        assert_eq!(
            saved(root, "a")["auth"],
            if newer {
                auth("another-login-a", 500)
            } else {
                a["auth"].clone()
            }
        );
    }
}

#[tokio::test]
async fn switching_clears_migrated_held_for_the_outgoing_account() {
    let (tmp, h) = setup();
    let root = tmp.path();
    home(root, "a");
    let mut a = row("a");
    a["held"] = true.into();
    put(root.join("logins.json"), &json!([a, row("b")]));
    h.switch(&key("b")).await.unwrap();
    assert_ne!(saved(root, "a")["held"], true);
    assert_eq!(saved(root, "b")["held"], true);
    h.forget(&key("b")).await.unwrap();
    assert_eq!(get(root.join("home/.credentials.json")), a["auth"]);
    assert_eq!(saved(root, "a")["held"], true);
}

#[tokio::test]
async fn legacy_profile_gains_its_uuid_only_with_its_unchanged_credential() {
    let (tmp, h) = setup();
    let root = tmp.path();
    let mut a = row("a");
    a["profile"].as_object_mut().unwrap().remove("accountUuid");
    put(root.join("logins.json"), &json!([a, row("b")]));
    home(root, "a");
    let profile = root.join("home/.claude.json");
    let mut mismatched = get(&profile);
    mismatched["oauthAccount"]["organizationUuid"] = "other-team".into();
    put(&profile, &mismatched);
    assert!(matches!(h.discover().await, Err(Error::Conflict)));
    assert_eq!(saved(root, "a"), a);
    home(root, "a");
    let view = h.discover().await.unwrap();
    assert!(view.present());
    assert_eq!(get(root.join("logins.json")).as_array().unwrap().len(), 2);
    assert_eq!(saved(root, "a")["profile"], row("a")["profile"]);
    assert_eq!(saved(root, "a")["auth"], a["auth"]);
}

#[tokio::test]
async fn home_run_accepts_a_known_seats_refresh_but_never_uses_an_older_copy() {
    let (tmp, h) = setup();
    let root = tmp.path();
    home(root, "a");
    let path = root.join("home/.credentials.json");
    let refreshed = auth("home-refresh", 300);
    put(&path, &refreshed);
    let run = h.prepare_run(&key("a"), Purpose::Usage).await.unwrap();
    assert!(run.active());
    assert_eq!(saved(root, "a")["auth"], refreshed);
    run.finish(false).await.unwrap();
    put(&path, &row("a")["auth"]);
    assert!(matches!(
        h.prepare_run(&key("a"), Purpose::Reply).await,
        Err(Error::Conflict)
    ));
    assert_eq!(saved(root, "a")["auth"], refreshed);
    assert_eq!(get(path), row("a")["auth"]);
}

#[tokio::test]
async fn switching_to_the_active_seat_installs_its_newer_saved_credential() {
    let (tmp, h) = setup();
    let root = tmp.path();
    home(root, "a");
    let latest = auth("saved-after-another-login", 500);
    let mut a = row("a");
    a["auth"] = latest.clone();
    put(root.join("logins.json"), &json!([a]));
    let key = key("a");
    assert!(matches!(
        h.prepare_run(&key, Purpose::Usage).await,
        Err(Error::Conflict)
    ));
    h.switch(&key).await.unwrap();
    assert_eq!(get(root.join("home/.credentials.json")), latest);
    assert_eq!(get(root.join("home/.claude.json"))["keep"], 789);
    assert_eq!(saved(root, "a")["auth"], latest);
    let run = h.prepare_run(&key, Purpose::Usage).await.unwrap();
    assert!(run.active());
    run.finish(false).await.unwrap();
}

#[tokio::test]
async fn guest_reply_uses_and_finishes_only_the_saved_account_directory() {
    let (temp, accounts) = setup();
    let root = temp.path();
    home(root, "a");
    let key = key("a");
    let nonce = "a".repeat(43);
    let run = accounts.prepare_guest_reply(&key, &nonce).await.unwrap();
    assert!(
        !run.active(),
        "guest run must never borrow the active login"
    );
    let directory = account_dir(root, "me@example.invalid");
    assert_eq!(run.directory(), directory);
    assert_eq!(get(directory.join(".credentials.json")), row("a")["auth"]);
    let renewed = auth("guest-renewed", 500);
    put(directory.join(".credentials.json"), &renewed);
    run.finish(false).await.unwrap();
    assert_eq!(saved(root, "a")["auth"], renewed);
    assert_eq!(get(root.join("home/.credentials.json")), row("a")["auth"]);
    assert_eq!(get(root.join("home/.claude.json"))["keep"], 789);
    assert!(!root.join("home/.moepie-claude-locks").exists());
}

#[tokio::test]
async fn guest_fence_blocks_concurrent_use_and_reopen_until_its_exact_receipt() {
    use moepie_core::proc::wsl_wire::{FENCE_FILE, LOCK_DIR, stopped_file};
    let (temp, owner) = setup();
    let root = temp.path();
    home(root, "b");
    let first = "a".repeat(43);
    let next = "b".repeat(43);
    let run = owner.prepare_guest_reply(&key("a"), &first).await.unwrap();
    let locks = run.directory().join(LOCK_DIR);
    assert!(!get(locks.join(FENCE_FILE))["armed"].as_bool().unwrap());
    assert!(owner.prepare_guest_reply(&key("a"), &next).await.is_err());
    let unrelated = owner.prepare_run(&key("c"), Purpose::Reply).await.unwrap();
    unrelated.finish(false).await.unwrap();
    run.arm_guest().unwrap();
    assert_eq!(get(locks.join(FENCE_FILE))["armed"], true);
    assert!(run.arm_guest().is_err());
    assert!(run.finish(false).await.is_err());
    drop(owner);
    let reopened = host(root, None);
    assert!(
        reopened
            .prepare_run(&key("a"), Purpose::Reply)
            .await
            .is_err()
    );
    assert!(reopened.switch(&key("a")).await.is_err());
    assert_eq!(get(root.join("home/.credentials.json")), row("b")["auth"]);
    fs::write(locks.join(stopped_file(&next)), &next).unwrap();
    fs::write(locks.join(stopped_file(&first)), &next).unwrap();
    assert!(
        reopened
            .prepare_guest_reply(&key("a"), &next)
            .await
            .is_err()
    );
    assert_eq!(get(locks.join(FENCE_FILE))["nonce"], first);
    fs::write(locks.join(stopped_file(&first)), &first).unwrap();
    let recovered = reopened
        .prepare_guest_reply(&key("a"), &next)
        .await
        .unwrap();
    assert!(!locks.join(stopped_file(&first)).exists());
    // A receipt predating the authorization cannot complete this run.
    assert!(recovered.arm_guest().is_err());
    assert!(
        reopened
            .prepare_run(&key("a"), Purpose::Reply)
            .await
            .is_err()
    );
    fs::remove_file(locks.join(stopped_file(&next))).unwrap();
    recovered.arm_guest().unwrap();
    fs::write(locks.join(stopped_file(&next)), &next).unwrap();
    recovered.finish(false).await.unwrap();
    assert!(!locks.join(FENCE_FILE).exists());
    assert!(!locks.join(stopped_file(&next)).exists());
    reopened.switch(&key("a")).await.unwrap();
}

#[tokio::test]
async fn an_unarmed_guest_reservation_can_be_reclaimed_after_a_host_exit() {
    use moepie_core::proc::wsl_wire::{FENCE_FILE, LOCK_DIR};
    let (temp, owner) = setup();
    let first = "a".repeat(43);
    let run = owner.prepare_guest_reply(&key("a"), &first).await.unwrap();
    let fence = run.directory().join(LOCK_DIR).join(FENCE_FILE);
    assert!(fence.is_file());
    drop(run);
    drop(owner);
    let reopened = host(temp.path(), None);
    let run = reopened
        .prepare_run(&key("a"), Purpose::Reply)
        .await
        .unwrap();
    assert!(!fence.exists());
    run.finish(false).await.unwrap();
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
if [ "$1" = -i ]; then
    [ "$#" = 1 ] || exit 7
    LC_ALL=C IFS=' ' read verb update s service a user w value
    [ "$verb $update $s $a $user $w" = 'add-generic-password -U -s -a synthetic -w' ] || exit 7
    printf '%s\n' "$service" >> "$d/services"
    exit 8
fi
[ "$2" = -s ] && [ "$4" = -a ] && [ "$5" = synthetic ] || exit 7
printf '%s\n' "$3" >> "$d/services"
case "$1" in
 find-generic-password) [ ! -f "$d/denied" ] || exit 36; [ -f "$d/$3" ] || exit 44; cat "$d/$3";;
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
async fn long_keychain_switch_uses_the_explicit_script_and_preserves_the_profile() {
    use std::os::unix::fs::PermissionsExt;
    let (tmp, _) = setup();
    let root = tmp.path();
    let mut login = row("a");
    login["auth"]["claudeAiOauth"]["accessToken"] = Value::String("synthetic".repeat(600));
    put(root.join("logins.json"), &json!([login]));
    fs::write(root.join("mode"), "claude").unwrap();
    for name in ["security", "runner"] {
        fs::write(
            root.join(name),
            include_bytes!("../signin_security/tool.py"),
        )
        .unwrap();
        fs::set_permissions(root.join(name), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let security =
        Security::new(root.join("security"), "synthetic").with_script(&root.join("runner"));
    let h = host(root, Some(security));
    let result = h.switch(&key("a")).await;
    let events = fs::read_to_string(root.join("events")).unwrap();
    assert!(!events.contains("argument"), "unexpected password argument");
    assert_eq!(result, Ok(()));
    assert!(get(root.join("item")) == login["auth"]);
    assert!(get(root.join("home/.claude.json"))["oauthAccount"] == login["profile"]);
    assert!(events.contains("script\ncreate\nscript\n"));
    let routes = fs::read_to_string(root.join("routes")).unwrap();
    assert!(routes.contains(
        "home script absent\nhome create absent\nhome script present\nhome find present\n"
    ));
    assert!(routes.ends_with("staged find absent\nstaged delete absent\n"));
    assert_eq!(routes.matches("staged find absent\n").count(), 2);
    assert_eq!(routes.matches("staged ").count(), 3);
    assert!(!routes.contains("home delete"));
    assert!(!root.join("staged-item").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn default_home_discovers_keychain_before_creating_the_missing_config() {
    let (tmp, _) = setup();
    let root = tmp.path();
    let user_home = root.join("user-home");
    let bin = executable(
        root,
        "security",
        r#"
d=${0%/*}
[ "$1" = find-generic-password ] && [ "$3" = 'Claude Code-credentials' ] && [ "$5" = synthetic ] || exit 7
[ -f "$d/synthetic-keychain" ] || exit 44
cat "$d/synthetic-keychain"
"#,
    );
    let clock = Arc::new(SystemClock);
    let library =
        Arc::new(Library::new(root, clock.clone(), vec![Arc::new(View::default())]).unwrap());
    let location = Location::home(&user_home, None, Some(Security::new(bin, "synthetic"))).unwrap();
    let h = Claude::new(library, location, clock).unwrap();
    assert!(h.discover().await.unwrap().present());
    assert!(!user_home.exists());
    fs::create_dir(&user_home).unwrap();
    put(root.join("synthetic-keychain"), &row("a")["auth"]);
    put(
        user_home.join(".claude.json"),
        &json!({"oauthAccount":row("a")["profile"]}),
    );
    let config = user_home.join(".claude");
    assert!(!config.exists());
    assert!(h.discover().await.unwrap().present());
    assert_eq!(saved(root, "a")["held"], true);
    assert!(config.join(".moepie-claude-locks/admit.lock").is_file());
    fs::remove_file(root.join("synthetic-keychain")).unwrap();
    fs::remove_dir_all(config).unwrap();
    assert!(h.discover().await.unwrap().present());
    let a = saved(root, "a");
    assert_eq!(a["held"], false);
    assert!(a["lapsed"].as_str().is_some_and(|s| !s.is_empty()));
}

#[cfg(unix)]
#[tokio::test]
async fn profile_edit_during_keychain_write_rolls_back_only_our_credential() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Change {
        Profile,
        ProfileAndCredential,
        Credential,
        SignOut,
        DifferentBackend,
        ReadDenied,
        ReplaceLock,
        ProfileWithoutOldCredential,
    }
    use Change::*;
    for change in [
        Profile,
        ProfileAndCredential,
        Credential,
        SignOut,
        DifferentBackend,
        ReadDenied,
        ReplaceLock,
        ProfileWithoutOldCredential,
    ] {
        let (tmp, _) = setup();
        let root = tmp.path();
        let home = root.join("home");
        let profile = home.join(".claude.json");
        let keychain = root.join(directory_service(home.to_str().unwrap()));
        let original = row("a")["auth"].to_string();
        let target = row("b")["auth"].to_string();
        if change != ProfileWithoutOldCredential {
            fs::write(&keychain, &original).unwrap();
        }
        put(
            &profile,
            &json!({"oauthAccount":row("a")["profile"],"model":"before"}),
        );
        let original_profile = fs::read_to_string(&profile).unwrap();
        let edited = format!(
            "{{ \"oauthAccount\": {}, \"model\": \"user edit\" }}\n",
            row("a")["profile"],
        );
        let edits_profile = matches!(
            change,
            Profile | ProfileAndCredential | ProfileWithoutOldCredential
        );
        if edits_profile {
            fs::write(root.join("next-profile"), &edited).unwrap();
        }
        let mut renewed = row("a")["auth"].clone();
        renewed["claudeAiOauth"]["accessToken"] = "synthetic-user-rotation".into();
        renewed["claudeAiOauth"]["expiresAt"] = 400.into();
        let rotates = matches!(change, ProfileAndCredential | Credential);
        if rotates {
            fs::write(root.join("next-credential"), renewed.to_string()).unwrap();
        }
        match change {
            SignOut => fs::write(root.join("sign-out-after-write"), []).unwrap(),
            DifferentBackend => fs::write(root.join("replace-backend-after-write"), []).unwrap(),
            ReadDenied => fs::write(root.join("deny-after-write"), []).unwrap(),
            ReplaceLock => fs::write(root.join("replace-lock-after-write"), []).unwrap(),
            _ => (),
        }
        let isolated = account_dir(root, "me@example.invalid · b");
        fs::create_dir_all(&isolated).unwrap();
        fs::write(isolated.join(".credentials.json"), &target).unwrap();
        let before = fs::read(root.join("logins.json")).unwrap();
        let fake = executable(
            root,
            "security",
            r#"
root=${0%/*}
case "$1" in
 find-generic-password)
    if [ -f "$root/deny-read" ]; then exit 36; fi
    if [ -f "$root/replace-lock-on-read" ]; then
        rm "$root/replace-lock-on-read"
        lock="$root/home/.claude.json.lock"
        mv "$lock" "$root/retired-lock"
        mkdir "$lock"
    fi
    [ -f "$root/$3" ] || exit 44
    cat "$root/$3";;
 -i)
    [ "$#" = 1 ] || exit 8
    LC_ALL=C IFS=' ' read verb update s service a user w value
    [ "$verb $update $s $a $user $w" = 'add-generic-password -U -s -a synthetic -w' ] || exit 8
    set -- "$verb" "$s" "$service"
    printf '%s' "$value" > "$root/$3"
    if [ -f "$root/next-profile" ]; then
        mv "$root/next-profile" "$root/home/.claude.json"
    fi
    if [ -f "$root/next-credential" ]; then
        mv "$root/next-credential" "$root/$3"
    fi
    if [ -f "$root/sign-out-after-write" ]; then
        rm "$root/$3"
    fi
    if [ -f "$root/replace-backend-after-write" ]; then
        mv "$root/$3" "$root/home/.credentials.json"
    fi
    if [ -f "$root/deny-after-write" ]; then
        mv "$root/deny-after-write" "$root/deny-read"
    fi
    if [ -f "$root/replace-lock-after-write" ]; then
        mv "$root/replace-lock-after-write" "$root/replace-lock-on-read"
    fi;;
 delete-generic-password) [ -f "$root/$3" ] || exit 44; rm "$root/$3";;
 *) exit 8;;
esac"#,
        );
        let h = host(root, Some(Security::new(fake, "synthetic")));
        let expected_error = match change {
            ReadDenied => Error::Read,
            ReplaceLock => Error::Lock,
            _ => Error::Conflict,
        };
        assert_eq!(h.switch(&key("b")).await, Err(expected_error), "{change:?}");
        let expected_profile = if edits_profile {
            edited
        } else {
            original_profile
        };
        assert_eq!(
            fs::read_to_string(&profile).unwrap(),
            expected_profile,
            "{change:?}"
        );
        match change {
            Profile => assert_eq!(fs::read_to_string(&keychain).unwrap(), original),
            ProfileAndCredential | Credential => {
                assert_eq!(fs::read_to_string(&keychain).unwrap(), renewed.to_string());
            }
            SignOut | DifferentBackend | ProfileWithoutOldCredential => assert!(!keychain.exists()),
            ReadDenied | ReplaceLock => assert_eq!(fs::read_to_string(&keychain).unwrap(), target),
        }
        if change == DifferentBackend {
            assert_eq!(
                fs::read_to_string(home.join(".credentials.json")).unwrap(),
                target
            );
        }
        assert_eq!(
            fs::read_to_string(isolated.join(".credentials.json")).unwrap(),
            target
        );
        assert_eq!(fs::read(root.join("logins.json")).unwrap(), before);
        assert_eq!(root.join("retired-lock").exists(), change == ReplaceLock);
        assert_eq!(
            home.join(".claude.json.lock").exists(),
            change == ReplaceLock
        );
        assert!(!home.join(".oauth_refresh.lock").exists());
        assert!(!root.join("home.lock").exists());
        if rotates {
            h.discover().await.unwrap();
            assert_eq!(saved(root, "a")["auth"], renewed);
            assert_eq!(saved(root, "b")["auth"], row("b")["auth"]);
        }
        if matches!(change, Profile | ProfileAndCredential | Credential) {
            let run = h.prepare_run(&key("b"), Purpose::Usage).await.unwrap();
            assert!(!run.active());
            assert_eq!(run.directory(), isolated);
            run.finish(false).await.unwrap();
        }
    }
}

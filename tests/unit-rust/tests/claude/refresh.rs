use super::accounts::{get, key, put, row, setup};
use moepie_core::{
    accounts::{
        Error, Library,
        claude::{Claude, Location, View},
    },
    clock::{Clock, SystemClock, Timestamp},
};
use serde_json::json;
use std::{
    fs,
    path::Path,
    sync::{Arc, OnceLock},
    time::Duration,
};

struct InspectClock<F>(F);

impl<F: Fn() + Send + Sync> Clock for InspectClock<F> {
    fn now(&self) -> Timestamp {
        (self.0)();
        SystemClock.now()
    }
}

fn observed_host(root: &Path, inspect: impl Fn() + Send + Sync + 'static) -> Claude {
    let clock = Arc::new(InspectClock(inspect));
    let library =
        Arc::new(Library::new(root, clock.clone(), vec![Arc::new(View::default())]).unwrap());
    let home = Location::home(root, Some(&root.join("home")), None).unwrap();
    Claude::new(library, home, clock).unwrap()
}

const LOCKS: [&str; 3] = [
    "home/.oauth_refresh.lock",
    "home.lock",
    "home/.claude.json.lock",
];

fn current(root: &Path) {
    put(root.join("home/.credentials.json"), &row("a")["auth"]);
    put(
        root.join("home/.claude.json"),
        &json!({"oauthAccount":row("a")["profile"],"keep":1}),
    );
}

#[tokio::test(start_paused = true)]
async fn refresh_under_each_cli_lock_is_saved_before_handover() {
    for (index, name) in LOCKS.iter().enumerate() {
        let (tmp, original) = setup();
        let root = tmp.path();
        current(root);
        original.discover().await.unwrap();
        let path = root.join("logins.json");
        let before = fs::read(&path).unwrap();
        // The clock also runs when lock guards are dropped. Record the first
        // save here and check it after the switch, outside the cleanup path.
        let saved_before_install = Arc::new(OnceLock::new());
        let observe = saved_before_install.clone();
        let old = before.clone();
        let inspect_root = root.to_owned();
        let host = observed_host(root, move || {
            if observe.get().is_some() {
                return;
            }
            let read = |name: &str| fs::read(inspect_root.join(name));
            let primary = read("logins.json");
            if primary.as_ref().is_ok_and(|bytes| bytes == &old) {
                return;
            }
            observe.get_or_init(|| {
                (
                    primary,
                    read("logins.json.bak"),
                    read("home/.claude.json"),
                    read("home/.credentials.json"),
                )
            });
        });
        let lock = root.join(name);
        fs::create_dir(&lock).unwrap();
        let target = key("b");
        let mut switch = std::pin::pin!(host.switch(&target));
        assert!(futures_util::poll!(&mut switch).is_pending());
        for (i, path) in LOCKS.iter().enumerate() {
            assert_eq!(root.join(path).is_dir(), i <= index, "{path}");
        }
        assert_eq!(fs::read(root.join("logins.json")).unwrap(), before);
        let mut rotated = row("a")["auth"].clone();
        rotated["claudeAiOauth"]["refreshToken"] = "synthetic-rotation".into();
        rotated["claudeAiOauth"]["expiresAt"] = 400.into();
        put(root.join("home/.credentials.json"), &rotated);
        fs::remove_dir(lock).unwrap();
        switch.await.unwrap();
        let (primary, backup, profile, auth) = saved_before_install.get().unwrap();
        let primary = primary.as_ref().unwrap();
        let parse = |bytes: &[u8]| serde_json::from_slice::<serde_json::Value>(bytes).unwrap();
        assert_eq!(
            parse(profile.as_ref().unwrap())["oauthAccount"],
            row("a")["profile"]
        );
        assert_ne!(parse(auth.as_ref().unwrap()), row("b")["auth"]);
        assert_eq!(backup.as_ref().unwrap(), &before);
        let staged = parse(primary);
        assert_eq!(staged[0]["held"], false);
        assert_ne!(staged[1]["held"], true);
        assert_eq!(staged[0]["auth"], rotated);
        assert_eq!(&fs::read(root.join("logins.json.bak")).unwrap(), primary);
        assert_eq!(get(&path)[0]["auth"], rotated);
        assert_eq!(get(&path)[1]["held"], true);
        assert_eq!(get(root.join("home/.credentials.json")), row("b")["auth"]);
        let profile = get(root.join("home/.claude.json"));
        assert_eq!(profile["oauthAccount"], row("b")["profile"]);
        assert_eq!(profile["keep"], 1);
        assert!(LOCKS.iter().all(|p| !root.join(p).exists()));
    }
}

#[tokio::test]
async fn discovery_recovers_the_outgoing_account_after_installation_fails() {
    let (tmp, original) = setup();
    let root = tmp.path();
    current(root);
    original.discover().await.unwrap();
    let path = root.join("logins.json");
    let home_auth = root.join("home/.credentials.json");
    let home_profile = root.join("home/.claude.json");
    let mut rotated = row("a")["auth"].clone();
    rotated["claudeAiOauth"]["accessToken"] = "synthetic-a-latest".into();
    rotated["claudeAiOauth"]["expiresAt"] = 400.into();
    put(&home_auth, &rotated);
    let mut edited_profile = get(&home_profile);
    edited_profile["keep"] = 2.into();
    let inspected_root = root.to_owned();
    let edited = edited_profile.clone();
    let host = observed_host(root, move || {
        let profile = inspected_root.join("home/.claude.json");
        if get(inspected_root.join("logins.json"))[0]["held"] == false && get(&profile) != edited {
            put(profile, &edited);
        }
    });
    assert_eq!(host.switch(&key("b")).await, Err(Error::Conflict));
    assert_eq!(get(&home_auth), rotated);
    assert_eq!(get(&home_profile), edited_profile);
    assert_eq!(get(&path)[0]["auth"], rotated);
    assert_eq!(get(&path)[0]["held"], false);
    assert_ne!(get(&path)[1]["held"], true);
    assert!(LOCKS.iter().all(|p| !root.join(p).exists()));
    super::accounts::host(root, None).discover().await.unwrap();
    assert_eq!(get(&path)[0]["held"], true);
    assert_ne!(get(&path)[1]["held"], true);
    assert_eq!(get(&path)[0]["auth"], rotated);
    assert!(
        get(&path)[0]["lapsed"]
            .as_str()
            .unwrap_or_default()
            .is_empty()
    );
}

#[tokio::test]
async fn discovery_recovers_after_the_held_write_fails() {
    for (rotate, sign_out) in [(true, false), (true, true), (false, true)] {
        let (tmp, original) = setup();
        let root = tmp.path();
        current(root);
        original.discover().await.unwrap();
        let path = root.join("logins.json");
        let home_auth = root.join("home/.credentials.json");
        let mut saved_auth = row("a")["auth"].clone();
        if rotate {
            saved_auth["claudeAiOauth"]["accessToken"] = "synthetic-a-just-refreshed".into();
            saved_auth["claudeAiOauth"]["expiresAt"] = 400.into();
            put(&home_auth, &saved_auth);
        }
        let inspect_root = root.to_owned();
        let blocked_once = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let blocked = blocked_once.clone();
        let host = observed_host(root, move || {
            use std::sync::atomic::Ordering::Relaxed;
            if blocked.load(Relaxed)
                || get(inspect_root.join("home/.claude.json"))["oauthAccount"]
                    != row("b")["profile"]
            {
                return;
            }
            assert_eq!(
                get(inspect_root.join("home/.credentials.json")),
                row("b")["auth"]
            );
            let backup = inspect_root.join("logins.json.bak");
            fs::rename(&backup, inspect_root.join("previous-backup")).unwrap();
            fs::create_dir(&backup).unwrap();
            blocked.store(true, Relaxed);
        });
        assert_eq!(host.switch(&key("b")).await, Err(Error::Write));
        assert!(blocked_once.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(get(&path)[0]["auth"], saved_auth);
        assert_eq!(get(&path)[0]["held"], false);
        assert_ne!(get(&path)[1]["held"], true);
        assert_eq!(get(&home_auth), row("b")["auth"]);
        assert!(LOCKS.iter().all(|p| !root.join(p).exists()));
        let backup = root.join("logins.json.bak");
        fs::remove_dir(&backup).unwrap();
        fs::rename(root.join("previous-backup"), backup).unwrap();
        if sign_out {
            fs::remove_file(&home_auth).unwrap();
            fs::remove_file(root.join("home/.claude.json")).unwrap();
        }
        super::accounts::host(root, None).discover().await.unwrap();
        let recovered = get(&path);
        assert_eq!(recovered[0]["auth"], saved_auth);
        assert_ne!(recovered[0]["held"], true);
        assert!(
            recovered[0]["lapsed"]
                .as_str()
                .unwrap_or_default()
                .is_empty(),
            "rotate={rotate}, sign_out={sign_out}"
        );
        assert_eq!(recovered[1]["held"] == true, !sign_out);
        assert_eq!(recovered[1]["auth"], row("b")["auth"]);
        assert_eq!(home_auth.exists(), !sign_out);
    }
}

#[tokio::test(start_paused = true)]
async fn held_lock_times_out_without_writes_and_allows_retry() {
    let (tmp, host) = setup();
    let root = tmp.path();
    current(root);
    let before = fs::read(root.join("logins.json")).unwrap();
    let lock = root.join(LOCKS[1]);
    fs::create_dir(&lock).unwrap();
    let target = key("b");
    let mut switch = std::pin::pin!(host.switch(&target));
    assert!(futures_util::poll!(&mut switch).is_pending());
    assert!(root.join(LOCKS[0]).is_dir());
    tokio::time::advance(Duration::from_secs(21)).await;
    assert_eq!(switch.await, Err(Error::Lock));
    assert!(lock.is_dir());
    assert!(!root.join(LOCKS[0]).exists());
    assert_eq!(get(root.join("home/.credentials.json")), row("a")["auth"]);
    assert_eq!(fs::read(root.join("logins.json")).unwrap(), before);
    assert!(!root.join("logins.json.bak").exists());
    fs::remove_dir(lock).unwrap();
    host.switch(&target).await.unwrap();
    assert_eq!(get(root.join("home/.credentials.json")), row("b")["auth"]);
}

#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn stale_refresh_lock_can_be_reclaimed() {
    let (tmp, host) = setup();
    let root = tmp.path();
    current(root);
    let lock = root.join(LOCKS[0]);
    fs::create_dir(&lock).unwrap();
    fs::File::open(&lock)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(120))
        .unwrap();
    host.switch(&key("b")).await.unwrap();
    assert!(!lock.exists());
    assert_eq!(get(root.join("home/.credentials.json")), row("b")["auth"]);
}

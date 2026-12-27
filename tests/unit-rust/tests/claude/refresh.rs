use super::accounts::{get, key, put, row, setup};
use moepie_core::accounts::Error;
use serde_json::json;
use std::{fs, path::Path, time::Duration};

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
        let (tmp, host) = setup();
        let root = tmp.path();
        current(root);
        let before = fs::read(root.join("logins.json")).unwrap();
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
        assert_eq!(get(root.join("logins.json"))[0]["auth"], rotated);
        assert_eq!(fs::read(root.join("logins.json.bak")).unwrap(), before);
        assert_eq!(get(root.join("home/.credentials.json")), row("b")["auth"]);
        let profile = get(root.join("home/.claude.json"));
        assert_eq!(profile["oauthAccount"], row("b")["profile"]);
        assert_eq!(profile["keep"], 1);
        assert!(LOCKS.iter().all(|p| !root.join(p).exists()));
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

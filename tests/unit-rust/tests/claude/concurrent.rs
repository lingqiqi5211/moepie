use super::accounts::{get, host, key, put, row};
use moepie_core::accounts::claude::Purpose;
use moepie_unit_tests::TestSandbox;
use serde_json::json;
use std::{fs, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

#[tokio::test]
async fn switch_and_forget_wait_for_the_active_home_run() {
    use super::accounts::setup;
    for forget in [false, true] {
        let (tmp, h) = setup();
        let root = tmp.path();
        let path = root.join("home/.credentials.json");
        put(&path, &row("a")["auth"]);
        put(
            root.join("home/.claude.json"),
            &json!({"oauthAccount":row("a")["profile"]}),
        );
        let run = h.prepare_run(&key("a"), Purpose::Reply).await.unwrap();
        assert!(run.active());
        let other = host(root, None);
        let mut change = std::pin::pin!(async {
            if forget {
                other.forget(&key("a")).await
            } else {
                other.switch(&key("b")).await
            }
        });
        assert!(
            futures_util::poll!(&mut change).is_pending(),
            "forget={forget}"
        );
        assert_eq!(get(&path), row("a")["auth"]);
        let mut rotated = row("a")["auth"].clone();
        rotated["claudeAiOauth"]["expiresAt"] = 500.into();
        rotated["claudeAiOauth"]["accessToken"] = "synthetic-home-rotation".into();
        put(&path, &rotated);
        run.finish(false).await.unwrap();
        change.await.unwrap();
        assert_eq!(get(&path), row("b")["auth"]);
        let rows = get(root.join("logins.json"));
        let saved = rows.as_array().unwrap().iter().find(|r| r["id"] == "a");
        if forget {
            assert!(saved.is_none());
        } else {
            assert_eq!(saved.unwrap()["auth"], rotated);
        }
    }
}

#[tokio::test]
async fn replacing_the_home_directory_cannot_change_the_owner_of_a_live_run() {
    use moepie_core::accounts::Error;
    let (tmp, h) = super::accounts::setup();
    let root = tmp.path();
    let home = root.join("home");
    put(home.join(".credentials.json"), &row("a")["auth"]);
    put(
        home.join(".claude.json"),
        &json!({"oauthAccount":row("a")["profile"]}),
    );
    let run = h.prepare_run(&key("a"), Purpose::Reply).await.unwrap();
    assert!(run.active());
    let before = fs::read(root.join("logins.json")).unwrap();
    let old = root.join("previous-home");
    if let Err(error) = fs::rename(&home, &old) {
        assert!(
            cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33)),
            "{error}"
        );
        run.finish(false).await.unwrap();
        fs::rename(&home, &old).unwrap();
        return;
    }
    fs::create_dir(&home).unwrap();
    let mut changed = row("a")["auth"].clone();
    changed["claudeAiOauth"]["accessToken"] = "synthetic-replacement-home".into();
    changed["claudeAiOauth"]["expiresAt"] = 450.into();
    put(home.join(".credentials.json"), &changed);
    put(
        home.join(".claude.json"),
        &json!({"oauthAccount":row("a")["profile"]}),
    );
    assert!(matches!(
        run.finish(false).await,
        Err(Error::Lock | Error::Conflict)
    ));
    assert_eq!(fs::read(root.join("logins.json")).unwrap(), before);
    assert_eq!(get(home.join(".credentials.json")), changed);
}

#[tokio::test]
async fn other_process() {
    if std::env::var_os("MOEPIE_TEST_ROLE").as_deref()
        != Some(std::ffi::OsStr::new("claude-synthetic-run"))
    {
        return;
    }
    let root = std::env::current_dir().unwrap();
    assert!(
        root.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("moepie-test-")
    );
    let shared =
        std::env::var_os("MOEPIE_TEST_SHARED_CLAUDE").as_deref() == Some(std::ffi::OsStr::new("1"));
    let h = if shared {
        shared_host(&root, &root.join("second-store"))
    } else {
        host(&root, None)
    };
    let account = key(if shared { "a" } else { "b" });
    let run = h.prepare_run(&account, Purpose::Reply).await.unwrap();
    assert_eq!(run.active(), shared);
    use std::io::{Read, Write};
    std::io::stdout().write_all(b"\x01").unwrap();
    std::io::stdout().flush().unwrap();
    let mut go = [0];
    std::io::stdin().read_exact(&mut go).unwrap();
    assert_eq!(go, [2]);
    let mut auth = row(if shared { "a" } else { "b" })["auth"].clone();
    auth["claudeAiOauth"]["accessToken"] = "synthetic-rotated".into();
    auth["claudeAiOauth"]["expiresAt"] = 300.into();
    put(run.directory().join(".credentials.json"), &auth);
    run.finish(false).await.unwrap();
}

#[tokio::test]
async fn switch_waits_for_another_process_and_installs_its_refresh() {
    let sandbox = TestSandbox::new();
    fs::create_dir(sandbox.path("home")).unwrap();
    put(sandbox.path("logins.json"), &json!([row("a"), row("b")]));
    switch_while_other_process_runs(&sandbox, false).await;
    let auth = get(sandbox.path("home/.credentials.json"));
    assert_eq!(auth["claudeAiOauth"]["accessToken"], "synthetic-rotated");
    assert_eq!(get(sandbox.path("logins.json"))[1]["auth"], auth);
    assert!(
        fs::read_dir(
            moepie_core::accounts::claude::account_dir(
                sandbox.home(),
                row("b")["user"].as_str().unwrap()
            )
            .join(".moepie-claude-locks")
        )
        .unwrap()
        .all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("run-"))
    );
}

async fn switch_while_other_process_runs(sandbox: &TestSandbox, shared: bool) {
    let mut child = sandbox
        .command(std::env::current_exe().unwrap())
        .args(["concurrent::other_process", "--exact", "--nocapture"])
        .env("MOEPIE_TEST_ROLE", "claude-synthetic-run")
        .env("MOEPIE_TEST_SHARED_CLAUDE", if shared { "1" } else { "0" })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = child.stdout.take().unwrap();
    let mut input = child.stdin.take().unwrap();
    let h = host(sandbox.home(), None);
    let result = timeout(Duration::from_secs(15), async {
        let mut ready = false;
        for _ in 0..2048 {
            if output.read_u8().await.unwrap() == 1 {
                ready = true;
                break;
            }
        }
        assert!(ready);
        let mut handover = h.handovers();
        let target = key("b");
        let mut switch = std::pin::pin!(h.switch(&target));
        assert!(futures_util::poll!(&mut switch).is_pending());
        assert_eq!(handover.try_recv().unwrap(), target);
        let credential = sandbox.path("home/.credentials.json");
        if shared {
            assert_eq!(get(&credential), row("a")["auth"]);
        } else {
            assert!(!credential.exists());
        }
        input.write_all(&[2]).await.unwrap();
        assert!(child.wait().await.unwrap().success());
        switch.await.unwrap();
    })
    .await;
    if result.is_err() {
        let _ = child.kill().await;
    }
    result.unwrap();
}

fn shared_host(
    root: &std::path::Path,
    store: &std::path::Path,
) -> moepie_core::accounts::claude::Claude {
    use moepie_core::{
        accounts::{
            Library,
            claude::{Claude, Location, View},
        },
        clock::SystemClock,
    };
    use std::sync::Arc;

    let clock = Arc::new(SystemClock);
    let library =
        Arc::new(Library::new(store, clock.clone(), vec![Arc::new(View::default())]).unwrap());
    let config = root.join("home");
    let home = Location::home(root, Some(&config), None).unwrap();
    Claude::new(library, home, clock).unwrap()
}

#[tokio::test]
async fn two_storage_roots_share_the_active_directory_gate_across_processes() {
    let sandbox = TestSandbox::new();
    let root = sandbox.home();
    let other_store = sandbox.path("second-store");
    fs::create_dir(&other_store).unwrap();
    fs::create_dir(sandbox.path("home")).unwrap();
    for store in [root.to_owned(), other_store.clone()] {
        put(store.join("logins.json"), &json!([row("a"), row("b")]));
    }
    let credential = sandbox.path("home/.credentials.json");
    put(&credential, &row("a")["auth"]);
    put(
        sandbox.path("home/.claude.json"),
        &json!({"oauthAccount":row("a")["profile"]}),
    );
    switch_while_other_process_runs(&sandbox, true).await;
    let outgoing = get(root.join("logins.json"))[0]["auth"].clone();
    assert_eq!(
        outgoing["claudeAiOauth"]["accessToken"],
        "synthetic-rotated"
    );
    assert_eq!(get(other_store.join("logins.json"))[0]["auth"], outgoing);
    assert_eq!(get(credential), row("b")["auth"]);
}

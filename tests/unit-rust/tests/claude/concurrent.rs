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
    let h = host(&root, None);
    let run = h.prepare_run(&key("b"), Purpose::Reply).await.unwrap();
    use std::io::{Read, Write};
    std::io::stdout().write_all(b"\x01").unwrap();
    std::io::stdout().flush().unwrap();
    let mut go = [0];
    std::io::stdin().read_exact(&mut go).unwrap();
    assert_eq!(go, [2]);
    let mut auth = row("b")["auth"].clone();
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
    let mut child = sandbox
        .command(std::env::current_exe().unwrap())
        .args(["concurrent::other_process", "--exact", "--nocapture"])
        .env("MOEPIE_TEST_ROLE", "claude-synthetic-run")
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
        assert!(!sandbox.path("home/.credentials.json").exists());
        input.write_all(&[2]).await.unwrap();
        assert!(child.wait().await.unwrap().success());
        switch.await.unwrap();
    })
    .await;
    if result.is_err() {
        let _ = child.kill().await;
    }
    result.unwrap();
    let auth = get(sandbox.path("home/.credentials.json"));
    assert_eq!(auth["claudeAiOauth"]["accessToken"], "synthetic-rotated");
    assert_eq!(get(sandbox.path("logins.json"))[1]["auth"], auth);
    assert!(
        fs::read_dir(sandbox.path("claude-accounts"))
            .unwrap()
            .all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".run-"))
    );
}

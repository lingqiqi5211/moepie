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

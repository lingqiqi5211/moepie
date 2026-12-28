use super::{Error, LinkOutput, link_failure, read_link};
use moepie_core::{accounts::claude::Cli, proc::Command};
use std::{fs, time::Duration};
use tokio::{io::AsyncWriteExt, time::timeout};

#[tokio::test]
async fn printed_link_waits_for_a_browser_link_from_the_same_attempt() {
    // Both pipes may reach EOF. Give read_link a real, already reaped child
    // so that a missing or invalid printed challenge cannot pass by waiting.
    let program = std::env::current_exe().unwrap();
    let mut child = Command::new(&program).arg("--list").spawn().unwrap();
    assert!(child.wait().await.unwrap().success());
    tokio::time::pause();
    for state in [Some("original"), Some("different"), None] {
        let root = tempfile::tempdir().unwrap();
        let dir = Cli {
            root: root.path().into(),
            executable: program.clone(),
            opener: program.clone(),
            security: None,
            loopback: true,
        }
        .sign_in()
        .unwrap();
        let folder = fs::read_dir(root.path().join("claude-accounts"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let mut output = [LinkOutput::default(), LinkOutput::default()];
        let mut stdout = tokio::io::empty();
        let (mut writer, mut stderr) = tokio::io::duplex(1);
        let link = read_link(&dir, &mut child, &mut stdout, &mut stderr, &mut output);
        tokio::pin!(link);

        // The final space fits only after read_link has consumed the newline.
        let printed = b"https://claude.com/cai/oauth/authorize?state=original&redirect_uri=https://platform.claude.com/oauth/code/callback\n ";
        tokio::select! {
            biased;
            _ = &mut link => panic!("returned before the browser grace period"),
            sent = timeout(Duration::from_secs(1), writer.write_all(printed)) => sent.unwrap().unwrap(),
        }
        drop(writer);
        assert!(
            timeout(Duration::from_millis(2900), &mut link)
                .await
                .is_err()
        );
        if let Some(value) = state {
            let url = format!(
                "https://claude.com/cai/oauth/authorize?state={value}&redirect_uri=http://localhost:8412/callback"
            );
            fs::write(folder.join(".opened-url"), url).unwrap();
        }
        let result = timeout(Duration::from_millis(200), link).await.unwrap();
        match state {
            Some("original") => assert_eq!(result.unwrap().port(), Some(8412)),
            Some(_) => assert!(matches!(result, Err(Error::Callback))),
            None => assert_eq!(result.unwrap().port(), None),
        }
    }
}

#[test]
fn short_link_diagnostics_never_authorize_a_paste_or_replace_another_error() {
    for text in [
        "https://claude.ai/oauth/authorize?z-a1_b-C",
        "\x1b[36mhttps://claude.ai/oauth/authorize?z-a1_b-C\x1b[0m\nnext\n",
    ] {
        for pipe in 0..2 {
            let mut output = [LinkOutput::default(), LinkOutput::default()];
            for b in text.bytes() {
                assert!(output[pipe].read(Some(b)).unwrap().is_none());
            }
            for error in [Error::Timeout, Error::Refused] {
                assert_eq!(link_failure(error, &output), Error::ClaudeShortLink);
            }
            for error in [Error::Callback, Error::Storage, Error::Canceled] {
                assert_eq!(link_failure(error, &output), error);
            }
        }
    }
}

#[test]
fn unrelated_output_keeps_the_original_login_failure() {
    for text in [
        "",
        "https://claude.ai.example.invalid/oauth/authorize?z-example",
        "https://claude.ai/oauth/authorize?z-",
        "https://claude.ai/oauth/authorize?z-example&state=another",
        "https://claude.ai/oauth/authorize?z-example#another",
        "https://claude.ai/oauth/authorize?z-example%20",
        "https://claude.ai/oauth/authorize?z-example=",
    ] {
        let mut output = [LinkOutput::default(), LinkOutput::default()];
        for b in text.bytes() {
            assert!(output[0].read(Some(b)).unwrap().is_none());
        }
        assert!(output[0].read(None).unwrap().is_none());
        for error in [Error::Timeout, Error::Refused] {
            assert_eq!(link_failure(error, &output), error);
        }
    }
}

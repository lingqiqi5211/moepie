use super::*;
use crate::claude_bridge::launch::Launcher;
use moepie_core::{accounts::claude::Cli, logins};
use std::fs;
use tokio::{io::duplex, time::timeout};

#[tokio::test(start_paused = true)]
async fn trust_moves_from_no_and_confirms_only_the_stable_private_workspace() {
    let root = std::env::temp_dir().join(format!("d2-ready-{}", logins::nonce().unwrap()));
    fs::create_dir_all(root.join("v2")).unwrap();
    let launcher = Launcher::new(Cli {
        root: root.clone(),
        executable: root.join("never-launched"),
        opener: root.join("never-launched"),
        security: None,
        loopback: false,
    });
    let work = launcher.workspace().unwrap();
    let path = work.path().display();
    let no = format!(
        "\x1b[2J\x1b[HQuick safety check\r\n{path}\r\n❯ No, exit\r\n  Yes, I trust this folder\r\n"
    );
    let yes = format!(
        "\x1b[2J\x1b[HQuick safety check\r\n{path}\r\n  No, exit\r\n❯ Yes, I trust this folder\r\n"
    );
    let (mut to_gateway, mut output) = duplex(4096);
    let (mut input, mut from_gateway) = duplex(4096);
    let terminal = async {
        let (_, options) = no.split_once("❯").unwrap();
        to_gateway
            .write_all(&no.as_bytes()[..no.find('❯').unwrap()])
            .await
            .unwrap();
        let mut key = [0; 3];
        assert!(
            timeout(Duration::from_millis(50), from_gateway.read(&mut key))
                .await
                .is_err()
        );
        to_gateway
            .write_all(format!("❯{options}").as_bytes())
            .await
            .unwrap();
        timeout(Duration::from_secs(1), from_gateway.read_exact(&mut key))
            .await
            .unwrap_or_else(|_| panic!("missing first Down for {path}"))
            .unwrap();
        assert_eq!(&key, b"\x1b[B");
        to_gateway.write_all(yes.as_bytes()).await.unwrap();
        assert!(
            timeout(Duration::from_millis(200), from_gateway.read(&mut key))
                .await
                .is_err()
        );
        to_gateway.write_all(no.as_bytes()).await.unwrap();
        timeout(
            Duration::from_millis(1500),
            from_gateway.read_exact(&mut key),
        )
        .await
        .expect("missing Down after redrawing No")
        .unwrap();
        assert_eq!(&key, b"\x1b[B");
        let painted = Instant::now();
        to_gateway.write_all(yes.as_bytes()).await.unwrap();
        assert_eq!(
            timeout(Duration::from_secs(1), from_gateway.read_u8())
                .await
                .expect("missing confirmation of Yes")
                .unwrap(),
            b'\r'
        );
        assert!(painted.elapsed() >= TRUST_SETTLE);
        to_gateway
            .write_all(
                "\x1b[2J\x1b[H────────\r\n❯\u{a0}Try \"refactor\"\r\n────────\r\n".as_bytes(),
            )
            .await
            .unwrap();
    };
    let (result, ()) = timeout(Duration::from_secs(4), async {
        tokio::join!(ready(&mut input, &mut output, Some(&work)), terminal)
    })
    .await
    .unwrap();
    assert!(result.is_ok());
    let mut input = Vec::new();
    let foreign = format!(
        "Quick safety check\r\n/unrelated/{path}\r\n❯ No, exit\r\n  Yes, I trust this folder\r\n"
    );
    let mut output = foreign.as_bytes();
    assert!(matches!(
        ready(&mut input, &mut output, Some(&work)).await,
        Err(Fault::Start(StartError::InteractiveUnavailable(_)))
    ));
    assert!(input.is_empty());
    drop(work);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn startup_leaves_unverified_and_blocked_screens_untouched() {
    for screen in [
        "Quick safety check\r\n/unrelated/workspace\r\n  No, exit\r\n❯ Yes, I trust this folder\r\n",
        "Select login method\r\n❯ 1. Claude account\r\n",
        "Bypass Permissions\r\n❯ I accept\r\n",
        "Security notes:\r\nPress Enter to continue\r\n",
        "Unknown confirmation screen\r\n❯ Accept\r\n",
    ] {
        let mut input = Vec::new();
        let mut output = screen.as_bytes();
        assert!(matches!(
            ready(&mut input, &mut output, None).await,
            Err(Fault::Start(StartError::InteractiveUnavailable(_)))
        ));
        assert!(input.is_empty(), "{screen}");
    }
}

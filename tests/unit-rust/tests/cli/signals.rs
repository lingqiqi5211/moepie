use super::*;
use std::os::unix::process::ExitStatusExt;

async fn signal(home: &TestSandbox, child: &moepie_core::proc::Child, name: &str) {
    let pid = child.id().unwrap().to_string();
    let sent = home
        .command("/bin/kill")
        .args([name, &pid])
        .output(LIMIT)
        .await
        .unwrap();
    assert!(sent.status.success(), "{sent:?}");
}

#[tokio::test]
async fn ignored_hup_survives_until_interrupt_and_durable_shutdown() {
    let home = TestSandbox::new();
    let root = home.path(".config/moepie");
    let mut process = home
        .command("/bin/sh")
        .args([
            "-c",
            "trap '' HUP; exec \"$0\" helper_program --exact --nocapture",
        ])
        .arg(std::env::current_exe().unwrap())
        .env("MOEPIE_TEST_ROLE", "cli-listener")
        .env("MAGPIE_ADDR", "127.0.0.1:0")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(process.stderr.take().unwrap()).lines();
    let at = timeout(LIMIT, async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if let Some(addr) = line.strip_prefix("gateway listening on http://") {
                return addr.parse::<std::net::SocketAddr>().unwrap();
            }
        }
        panic!("listener stopped");
    })
    .await
    .unwrap();
    assert!(at.ip().is_loopback() && !matches!(at.port(), 0 | 3425 | 3430));
    signal(&home, &process, "-HUP").await;
    for _ in 0..3 {
        assert_eq!(
            moepie_server::serve::gateway_pid(at).await.unwrap(),
            process.id()
        );
    }
    assert_eq!(leases(&root), 1);
    signal(&home, &process, "-INT").await;
    assert_eq!(
        timeout(LIMIT, process.wait())
            .await
            .unwrap()
            .unwrap()
            .signal(),
        Some(2)
    );
    assert_eq!(leases(&root), 0);
    assert_one_call(&root);
}

#[tokio::test]
async fn log_follows_until_signal_exit() {
    let home = TestSandbox::new();
    let mut child = home
        .helper("cli-log")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let ready = timeout(LIMIT, lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(ready.contains("Waiting for"), "{ready}");
    signal(&home, &child, "-INT").await;
    assert_eq!(
        timeout(LIMIT, child.wait())
            .await
            .unwrap()
            .unwrap()
            .signal(),
        Some(2)
    );
}

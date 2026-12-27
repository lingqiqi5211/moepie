//! The real CLI in a private installation. No user service manager is invoked.
use super::*;

#[tokio::test]
async fn directory_cli_entry() {
    if env::var_os("MOEPIE_BASELINE").is_some() {
        return;
    }
    let home = TestSandbox::create();
    let binary = home.path(&format!("moepie{}", env::consts::EXE_SUFFIX));
    fs::copy(build_next(), &binary).unwrap();
    let cli = Target {
        binary,
        legacy: false,
    };
    let root = home.path(".config/moepie");
    check_cli_output(&cli, &home, &root).await;
    let mut child = serve_directory(&cli, &home);
    let address = timeout(Duration::from_secs(30), async {
        let mut tick = interval(Duration::from_millis(30));
        let mut text = String::new();
        loop {
            tick.tick().await;
            // A duplicated file handle shares its offset with the child.
            let mut reader = fs::File::open(home.path("gateway.log")).unwrap();
            text.clear();
            reader.read_to_string(&mut text).unwrap();
            assert!(child.0.try_wait().unwrap().is_none(), "{text}");
            if let Some(port) = text
                .split_inclusive('\n')
                .filter(|s| s.ends_with('\n'))
                .find_map(|s| {
                    s.trim_end()
                        .strip_prefix("gateway listening on http://127.0.0.1:")
                        .and_then(|p| p.parse::<u16>().ok())
                })
            {
                assert!(!matches!(port, 0 | 3425 | 3430));
                break format!("http://127.0.0.1:{port}/");
            }
        }
    })
    .await
    .unwrap();
    #[cfg(target_os = "linux")]
    {
        let limits = fs::read_to_string(format!("/proc/{}/limits", child.0.id())).unwrap();
        let line = limits
            .lines()
            .find_map(|s| s.strip_prefix("Max open files"))
            .unwrap();
        let mut fields = line.split_whitespace();
        let soft = fields.next().unwrap();
        let hard = fields.next().unwrap();
        assert_eq!(soft, hard, "gateway inherited the reduced soft limit");
        assert!(soft.parse::<u64>().unwrap() > 96);
    }
    #[cfg(target_os = "macos")]
    let _connections = open_connections(&address).await;
    let response: Value = Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .get(address)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(response["pid"], child.0.id());
    assert!(root.join("v2/gateway.json").is_file());
    check_isolated_codex(&cli, &home, &root).await;
    #[cfg(target_os = "macos")]
    drop(_connections);
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        child.0.signal(libc::SIGTERM).unwrap();
        timeout(Duration::from_secs(35), async {
            let mut tick = interval(Duration::from_millis(25));
            loop {
                tick.tick().await;
                if let Some(status) = child.0.try_wait().unwrap() {
                    assert_eq!(status.signal(), Some(libc::SIGTERM));
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert!(
            fs::read_dir(root.join(".moepie-runtime"))
                .unwrap()
                .all(|e| !e.unwrap().file_name().to_string_lossy().starts_with("run-"))
        );
    }
    // On Windows the private job ends with CliProcess. This is not a console event.
    drop(child);
}

async fn check_isolated_codex(cli: &Target, home: &TestSandbox, root: &Path) {
    let decoy = home.path("synthetic-login");
    fs::create_dir_all(&decoy).unwrap();
    fs::write(decoy.join("auth.json"), "unreadable-fixture").unwrap();
    let mut cmd = cli.command(home);
    cmd.args(["accounts", "add", "codex"])
        .env("CODEX_HOME", &decoy);
    let reply = bounded_output(cmd).await;
    assert_eq!(reply.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&reply.stderr).contains("sign-in unavailable"));
    assert_eq!(
        fs::read(decoy.join("auth.json")).unwrap(),
        b"unreadable-fixture"
    );
    assert!(!root.join("logins.json").exists());
}

async fn check_cli_output(cli: &Target, home: &TestSandbox, root: &Path) {
    for (args, code, needle) in [
        (
            &["version"][..],
            0,
            concat!("moepie ", env!("CARGO_PKG_VERSION")),
        ),
        (&["licenses"][..], 0, "此版本尚未附带第三方组件公告"),
        (
            &["serve", "--invalid=private-value"][..],
            2,
            "Invalid arguments",
        ),
    ] {
        let mut cmd = cli.command(home);
        let mut stdout = tempfile::tempfile_in(home.home()).unwrap();
        cmd.args(args).stdout(stdout.try_clone().unwrap());
        let output = bounded_output(cmd).await;
        assert_eq!(output.status.code(), Some(code));
        stdout.rewind().unwrap();
        let mut text = String::from_utf8(output.stderr).unwrap();
        stdout.read_to_string(&mut text).unwrap();
        assert!(text.contains(needle) && !text.contains("private-value"));
        assert!(!root.exists());
    }
}

fn serve_directory(cli: &Target, home: &TestSandbox) -> CliProcess {
    #[cfg(unix)]
    let mut cmd = {
        // Only this child gets a small soft limit. Keep the test runner unchanged.
        let mut cmd = Target {
            binary: "/bin/sh".into(),
            legacy: false,
        }
        .command(home);
        cmd.args(["-c", r#"ulimit -S -n 96 && exec "$1" serve"#, "test"])
            .arg(&cli.binary);
        cmd
    };
    #[cfg(not(unix))]
    let mut cmd = {
        let mut cmd = cli.command(home);
        cmd.arg("serve");
        cmd
    };
    let log = fs::File::create(home.path("gateway.log")).unwrap();
    cmd.env("MAGPIE_ADDR", "127.0.0.1:0").stderr(log);
    CliProcess::spawn(cmd)
}

#[cfg(target_os = "macos")]
async fn open_connections(address: &str) -> Vec<tokio::net::TcpStream> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let endpoint = address
        .strip_prefix("http://")
        .unwrap()
        .trim_end_matches('/');
    timeout(Duration::from_secs(10), async {
        let mut sockets = Vec::new();
        for _ in 0..112 {
            let mut stream = tokio::net::TcpStream::connect(endpoint).await.unwrap();
            stream
                .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .await
                .unwrap();
            let mut status = [0; 12];
            stream.read_exact(&mut status).await.unwrap();
            assert_eq!(&status, b"HTTP/1.1 200");
            sockets.push(stream);
        }
        sockets
    })
    .await
    .expect("gateway did not accept more than 96 open files")
}

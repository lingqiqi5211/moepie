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
        let mut cmd = cli.command(&home);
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
    let mut cmd = cli.command(&home);
    let log = fs::File::create(home.path("gateway.log")).unwrap();
    cmd.arg("serve")
        .env("MAGPIE_ADDR", "127.0.0.1:0")
        .stderr(log);
    let mut child = CliProcess::spawn(cmd);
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

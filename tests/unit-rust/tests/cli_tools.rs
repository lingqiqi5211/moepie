#[cfg(unix)]
#[tokio::test]
async fn gateway_limit_is_scoped_to_serving() {
    use moepie_server::serve::raise_file_limit;
    use moepie_unit_tests::TestSandbox;
    use std::time::Duration;
    let home = TestSandbox::new();
    if moepie_unit_tests::role().as_deref() != Some("cli-files") {
        let output = home
            .command("/bin/sh")
            .args([
                "-c",
                r#"ulimit -S -n 96 && exec "$1" --exact gateway_limit_is_scoped_to_serving"#,
                "test",
            ])
            .arg(std::env::current_exe().unwrap())
            .env("MOEPIE_TEST_ROLE", "cli-files")
            .output(Duration::from_secs(15))
            .await
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        return;
    }
    let read = || async {
        let result = home
            .command("/bin/sh")
            .args(["-c", "ulimit -S -n"])
            .output(Duration::from_secs(3))
            .await
            .unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout)
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap()
    };
    assert_eq!(read().await, 96);
    {
        let _raised = raise_file_limit(Some(128)).unwrap();
        assert_eq!(read().await, 128);
        let _lower = raise_file_limit(Some(64)).unwrap();
        assert_eq!(read().await, 128);
    }
    assert_eq!(read().await, 96);
}

#[cfg(unix)]
#[test]
fn service_tools_use_only_the_migration_search_path() {
    use moepie_core::migrate::SystemHost;
    use std::path::Path;
    for path in [
        "/bin/systemctl",
        "/usr/sbin/loginctl",
        "/run/current-system/sw/bin/id",
        "/bin/launchctl",
    ] {
        let expected = Path::new(path);
        let name = expected.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            SystemHost::service_tool(name, |p| p == expected).unwrap(),
            expected
        );
    }
    assert!(SystemHost::service_tool("../id", |_| true).is_err());
    assert!(
        SystemHost::service_tool("systemctl", |p| p == Path::new("/home/bin/systemctl")).is_err()
    );
}

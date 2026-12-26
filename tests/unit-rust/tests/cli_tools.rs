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

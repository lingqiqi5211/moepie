use moepie_core::{
    fs_store::{Access, write_atomic},
    gateway_settings::{Error, GatewayFile, GatewaySettings},
};
use serde_json::{Value, json};
use std::{fs, time::Duration};

#[test]
fn gateway_revisions_backups_and_public_projection() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let public = root.join("settings.json");
    write_atomic(
        &public,
        br#"{"lang":"ja","trayUsage":"p|a","legacy":123}"#,
        Access::Private,
    )
    .unwrap();
    assert!(matches!(GatewayFile::open(root), Err(Error::Missing)));
    let store = GatewayFile::create(root, GatewaySettings::default()).unwrap();
    let prev = store.snapshot();
    assert_eq!(prev.settings.listen_port(), 3425);
    assert!(!prev.settings.lan);
    assert_eq!(prev.settings.classify_wait(), Duration::from_secs(8));
    let path = GatewayFile::path(root);
    let initial = fs::read(&path).unwrap();
    let second = GatewayFile::open(root).unwrap();
    let revision = prev.revision();
    let settings = GatewaySettings {
        port: 5191,
        lan: true,
        allow_ips: vec!["bad-entry".into()],
        cors_origins: vec!["https://a.invalid".into()],
        retry_after_cap: Some(0),
        proxy: "direct".into(),
        classify_timeout: 60,
        ..Default::default()
    };
    let changed = store.replace(&revision, settings).unwrap();
    assert_ne!(changed.revision(), revision);
    assert_eq!(fs::read(path.with_added_extension("bak")).unwrap(), initial);
    assert!(matches!(
        second.replace(&revision, prev.settings.clone()),
        Err(Error::Conflict)
    ));
    let reread = second.reload().unwrap();
    assert_eq!(reread.settings.retry_after_cap, Some(0));
    assert_eq!(reread.settings.allow_ips, ["bad-entry"]);
    assert_eq!(reread.settings.classify_wait(), Duration::from_secs(60));
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(public).unwrap()).unwrap(),
        json!({"lang":"ja","trayUsage":"p|a","legacy":123,"port":5191})
    );
    assert_eq!(
        store
            .replace(&changed.revision(), changed.settings.clone())
            .unwrap()
            .revision(),
        changed.revision()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in [&path, &path.with_added_extension("bak")] {
            assert_eq!(
                fs::metadata(file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}

#[test]
fn invalid_access_never_becomes_an_empty_list() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = GatewayFile::path(root);
    let store = GatewayFile::create(
        root,
        GatewaySettings {
            lan: true,
            allow_ips: vec!["10.0.0.8".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    doc["settings"].as_object_mut().unwrap().remove("allowIPs");
    let missing = serde_json::to_vec(&doc).unwrap();
    for (i, bytes) in [missing.as_slice(), b"{"].into_iter().enumerate() {
        write_atomic(&path, bytes, Access::Private).unwrap();
        assert!(matches!(store.reload(), Err(Error::Invalid)));
        assert!(matches!(GatewayFile::open(root), Err(Error::Invalid)));
        assert_eq!(store.snapshot().settings.allow_ips, ["10.0.0.8"]);
        assert_eq!(
            fs::read(path.with_added_extension(format!("bad-{}", i + 1))).unwrap(),
            bytes
        );
    }
    let future = br#"{"version":2,"access":0}"#;
    write_atomic(&path, future, Access::Private).unwrap();
    assert!(matches!(store.reload(), Err(Error::NewerVersion)));
    assert!(matches!(
        store.replace(&store.snapshot().revision(), Default::default()),
        Err(Error::NewerVersion)
    ));
    assert!(!path.with_added_extension("bad-3").exists());
    assert_eq!(fs::read(&path).unwrap(), future);
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(matches!(store.reload(), Err(Error::Io)));
    assert!(matches!(GatewayFile::open(root), Err(Error::Io)));
    assert_eq!(store.snapshot().settings.allow_ips, ["10.0.0.8"]);
}

#[test]
fn global_proxy_is_validated_before_publication() {
    for raw in [
        "ftp://bad.invalid",
        "http://[bad",
        "  ftp://name:sample@bad.invalid ",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let settings = GatewaySettings {
            proxy: raw.into(),
            ..Default::default()
        };
        assert!(matches!(
            GatewayFile::create(root, settings.clone()),
            Err(Error::Invalid)
        ));
        let path = GatewayFile::path(root);
        assert!(!path.exists());
        let store = GatewayFile::create(root, Default::default()).unwrap();
        let before = fs::read(&path).unwrap();
        assert!(matches!(
            store.replace(&store.snapshot().revision(), settings),
            Err(Error::Invalid)
        ));
        assert_eq!(store.snapshot().settings.proxy, "");
        assert_eq!(fs::read(&path).unwrap(), before);
        let mut doc: Value = serde_json::from_slice(&before).unwrap();
        doc["settings"]["proxy"] = json!(raw);
        write_atomic(&path, &serde_json::to_vec(&doc).unwrap(), Access::Private).unwrap();
        assert!(matches!(store.reload(), Err(Error::Invalid)));
        assert_eq!(store.snapshot().settings.proxy, "");
    }
    for raw in [
        " direct ",
        "host.invalid:8123",
        "socks5://a:b%40c@host.invalid:1080",
        "socks5h://host.invalid:1080",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let settings = GatewaySettings {
            proxy: raw.into(),
            ..Default::default()
        };
        let store = GatewayFile::create(dir.path(), settings).unwrap();
        assert_eq!(store.reload().unwrap().settings.proxy, raw);
    }
}

#[test]
fn failed_discovery_export_is_explicit_and_repairable() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = GatewayFile::create(root, Default::default()).unwrap();
    let public = root.join("settings.json");
    assert!(!public.exists());
    write_atomic(&public, b"{", Access::Private).unwrap();
    let next = GatewaySettings {
        port: 5012,
        ..Default::default()
    };
    assert!(matches!(
        file.replace(&file.snapshot().revision(), next.clone()),
        Err(Error::Discovery)
    ));
    assert_eq!(fs::read(&public).unwrap(), b"{");
    let rev = file.reload().unwrap().revision();
    write_atomic(&public, b"{}", Access::Private).unwrap();
    assert_eq!(file.replace(&rev, next).unwrap().revision(), rev);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(public).unwrap()).unwrap(),
        json!({"port":5012})
    );
}

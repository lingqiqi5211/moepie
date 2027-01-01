use std::{
    fs,
    path::Path,
    sync::{Arc, Barrier},
    thread,
    time::Duration,
};

use moepie_core::{
    fs_store::FileLock,
    providers::{
        ProviderError as Error, ProviderFile, ProviderSet, ProviderSettings, ProviderStore,
    },
};
use moepie_unit_tests::TestSandbox;

#[path = "providers/display_names.rs"]
mod display_names;

fn entry(id: &str) -> ProviderSettings {
    let mut p = ProviderSettings::new(id);
    p.endpoints.chat = Some("https://relay.invalid/v1".into());
    p.add_key("sample-one", None).unwrap();
    p
}

fn rev(set: &ProviderSet, id: &str) -> String {
    set.get(id).unwrap().revision()
}

fn private(path: &Path) {
    assert!(path.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn storage_round_trip_preserves_extensions_and_private_file_modes() {
    let home = TestSandbox::new();
    let path = home.path("sub/providers.json");
    assert!(matches!(ProviderFile::open(&path), Err(Error::Missing)));
    let store = ProviderFile::create(&path).unwrap();
    private(&path);
    let mut p = entry("a");
    p.enabled = false;
    p.models = vec!["z".into(), "a/b".into()];
    p.headers.insert("X-Test".into(), "sample-header".into());
    let raw = r#"{"future":{"n":123456789012345678901234567890,"values":[null,"sample"]}}"#;
    for fields in [
        &mut p.discovery,
        &mut p.routing,
        &mut p.billing,
        &mut p.accounts,
        &mut p.display,
        &mut p.transport,
        &mut p.history,
        &mut p.extra_body,
    ] {
        *fields = serde_json::from_str(raw).unwrap();
    }
    let set = store.insert(p.clone()).unwrap();
    assert!(matches!(store.insert(p), Err(Error::Exists)));
    let id = &set.get("a").unwrap().keys[0].id;
    let first = rev(&set, "a");
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, [b"\xef\xbb\xbf".as_slice(), &bytes].concat()).unwrap();
    let before = fs::read(&path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let same = store.update("a", &first, |_| Ok(())).unwrap();
    assert_eq!(rev(&same, "a"), first);
    assert_eq!(fs::read(&path).unwrap(), before);
    private(&path);
    let old_handle = fs::File::open(&path).unwrap();
    let saved = store
        .update("a", &first, |p| p.replace_key(id, "sample-two"))
        .unwrap();
    assert_eq!(
        std::io::read_to_string(old_handle).unwrap().as_bytes(),
        before
    );
    assert!(fs::read_dir(path.parent().unwrap()).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".providers.json.")
    }));
    let second = rev(&saved, "a");
    assert_ne!(first, second);
    assert_eq!(set.get("a").unwrap().keys[0].secret(), "sample-one");
    let copy = home.path("sub/providers.json.bak");
    private(&copy);
    assert_eq!(fs::read(&copy).unwrap(), before);
    let reopened = ProviderFile::open(&path).unwrap().snapshot();
    assert_eq!(rev(&reopened, "a"), second);
    let p = reopened.get("a").unwrap();
    assert_eq!(p.keys[0].secret(), "sample-two");
    assert_eq!(&p.keys[0].id, id);
    assert_eq!(p.headers["X-Test"], "sample-header");
    assert_eq!(p.models, ["z", "a/b"]);
    assert!(!p.enabled);
    for fields in [
        &p.discovery,
        &p.routing,
        &p.billing,
        &p.accounts,
        &p.display,
        &p.transport,
        &p.history,
        &p.extra_body,
    ] {
        assert_eq!(serde_json::to_string(fields).unwrap(), raw);
    }
}

#[test]
fn bad_edits_are_set_aside_once_never_publish_and_recover_after_repair() {
    let home = TestSandbox::new();
    let path = home.path("p");
    let store = ProviderFile::create(&path).unwrap();
    let working = store.insert(entry("a")).unwrap();
    let bytes = fs::read(&path).unwrap();
    let revision = rev(&working, "a");
    let bad: &[&[u8]] = &[
        b"{", b"", &[0;128], br#"{"version":0,"providers":[]}"#,
        br#"{"version":1,"providers":[],"sample-secret":true}"#,
        br#"{"version":1,"providers":null}"#,
        br#"{"version":1,"providers":[{"id":"a","name":"x","enabled":false,"models":[],"endpoints":{}}]}"#,
        br#"{"version":1,"providers":[{"id":"a","name":"x","enabled":true,"models":[],"endpoints":{"chat":"https://x.invalid"},"sample-secret":1}]}"#,
        br#"{"version":1,"providers":[{"id":"a","name":"x","enabled":true,"models":[],"endpoints":{"chat":"https://x.invalid"},"keys":[{"id":"k","secret":"dummy","enabled":true,"sample-secret":1}]}]}"#,
    ];
    for (i, contents) in bad.iter().enumerate() {
        fs::write(&path, contents).unwrap();
        let err = store.reload().err().unwrap();
        if i == 3 {
            assert_eq!(err.kind(), &Error::Version);
        }
        assert!(!format!("{err} {err:?}").contains("sample-secret"));
        assert_eq!(
            store
                .update("a", &revision, |_| panic!("must not edit"))
                .err(),
            Some(err)
        );
        assert!(ProviderFile::open(&path).is_err());
        assert!(matches!(ProviderFile::create(&path), Err(Error::Exists)));
        assert!(Arc::ptr_eq(&store.snapshot(), &working));
        assert_eq!(fs::read(&path).unwrap(), *contents);
        let copy = home.path(&format!("p.bad-{}", i + 1));
        private(&copy);
        assert_eq!(fs::read(&copy).unwrap(), *contents);
        fs::File::options()
            .write(true)
            .open(&copy)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        assert!(store.reload().is_err());
        assert_eq!(
            fs::metadata(&copy).unwrap().modified().unwrap(),
            std::time::UNIX_EPOCH
        );
        assert!(!home.path(&format!("p.bad-{}", i + 2)).exists());
    }
    fs::remove_file(&path).unwrap();
    assert_eq!(store.reload().err(), Some(Error::Missing));
    assert_eq!(store.insert(entry("other")).err(), Some(Error::Missing));
    fs::create_dir(&path).unwrap();
    assert_eq!(store.reload().err(), Some(Error::Io));
    assert_eq!(store.delete("a", &revision).err(), Some(Error::Io));
    assert!(Arc::ptr_eq(&store.snapshot(), &working));
    fs::remove_dir(&path).unwrap();
    let repaired = String::from_utf8(bytes)
        .unwrap()
        .replace("sample-one", "sample-new");
    fs::write(&path, &repaired).unwrap();
    assert_eq!(
        store.update("a", &revision, |_| Ok(())).err(),
        Some(Error::Conflict)
    );
    let next = store.reload().unwrap();
    assert_ne!(rev(&next, "a"), revision);
    assert_eq!(
        store.snapshot().get("a").unwrap().keys[0].secret(),
        "sample-new"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), repaired);
}

#[test]
fn checking_provider_recovery_leaves_both_files_untouched() {
    let home = TestSandbox::new();
    let path = home.path("providers.json");
    let backup = path.with_added_extension("bak");
    let check = || ProviderFile::check_writable(&path);
    assert_eq!(check(), Err(Error::Missing));
    let file = ProviderFile::create(&path).unwrap();
    assert_eq!(check(), Ok(()));
    assert!(!backup.exists());
    file.insert(entry("p")).unwrap();
    let saved = || {
        [&path, &backup].map(|p| {
            (
                fs::read(p).unwrap(),
                fs::metadata(p).unwrap().modified().unwrap(),
            )
        })
    };
    let before = saved();
    let lock = FileLock::take(&path.with_added_extension("lock"), Duration::ZERO).unwrap();
    assert_eq!(check(), Err(Error::Busy));
    drop(lock);
    #[cfg(windows)]
    for (target, expected) in [(&path, Error::Io), (&backup, Error::Backup)] {
        use std::os::windows::fs::OpenOptionsExt;
        let held = fs::File::options()
            .read(true)
            .share_mode(3)
            .open(target)
            .unwrap();
        assert_eq!(check(), Err(expected));
        drop(held);
        let mut mode = fs::metadata(target).unwrap().permissions();
        let original = mode.clone();
        mode.set_readonly(true);
        fs::set_permissions(target, mode).unwrap();
        let result = check();
        fs::set_permissions(target, original).unwrap();
        assert!(result.is_err());
    }
    assert_eq!(check(), Ok(()));
    assert_eq!(saved(), before);
    fs::remove_file(&backup).unwrap();
    fs::create_dir(&backup).unwrap();
    assert_eq!(check(), Err(Error::Backup));
    fs::remove_dir(&backup).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&path, &backup).unwrap();
        assert_eq!(check(), Err(Error::Backup));
        fs::remove_file(&backup).unwrap();
    }
    fs::write(&path, "{").unwrap();
    assert_eq!(check().unwrap_err().kind(), &Error::Invalid);
    assert_eq!(fs::read(&path).unwrap(), b"{");
    assert!(!path.with_added_extension("bad-1").exists());
    assert!(
        !fs::read_dir(home.home())
            .unwrap()
            .flatten()
            .any(|e| e.path().extension().is_some_and(|ext| ext == "tmp"))
    );
}

#[test]
fn unreadable_quarantine_slot_never_gets_replaced() {
    let home = TestSandbox::new();
    let path = home.path("p");
    fs::write(&path, b"{").unwrap();
    fs::create_dir(home.path("p.bad-1")).unwrap();
    assert_eq!(ProviderFile::open(&path).err(), Some(Error::Backup));
    assert!(home.path("p.bad-1").is_dir());
    assert!(!home.path("p.bad-2").exists());
}

#[test]
fn an_existing_quarantine_copy_survives_a_gap_in_the_numbering() {
    let home = TestSandbox::new();
    let path = home.path("p");
    fs::write(&path, b"{").unwrap();
    let archive = home.path("p.bad-3");
    fs::write(&archive, b"{").unwrap();
    fs::File::options()
        .write(true)
        .open(&archive)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&archive, fs::Permissions::from_mode(0o644)).unwrap();
    }
    assert!(ProviderFile::open(&path).is_err());
    assert!(!home.path("p.bad-1").exists());
    private(&archive);
    assert_eq!(fs::read(&archive).unwrap(), b"{");
    assert_eq!(
        fs::metadata(&archive).unwrap().modified().unwrap(),
        std::time::UNIX_EPOCH
    );
}

#[test]
fn invalid_or_conflicting_writes_never_change_disk_or_snapshot() {
    let home = TestSandbox::new();
    let path = home.path("p");
    let store = ProviderFile::create(&path).unwrap();
    let working = store.insert(entry("a")).unwrap();
    let before = fs::read(&path).unwrap();
    let revision = rev(&working, "a");
    for (expected, edit) in [
        (Error::Id, 0),
        (Error::Endpoint, 1),
        (Error::Models, 2),
        (Error::Proxy, 3),
        (Error::Header, 4),
        (Error::Options, 5),
        (Error::Key, 6),
        (Error::LastKey, 7),
        (Error::Options, 8),
        (Error::Proxy, 9),
        (Error::Key, 10),
        (Error::Header, 11),
        (Error::Key, 12),
        (Error::Invalid, 13),
    ] {
        let result = store.update("a", &revision, |p| {
            match edit {
                0 => p.id = "other".into(),
                1 => p.endpoints.chat = Some("https://example.invalid/?key=sample-private".into()),
                2 => p.models = vec!["same".into(); 2],
                3 => p.proxy = Some("ftp://sample-private".into()),
                4 => {
                    p.headers
                        .insert("X-Test".into(), "test\r\nsample-private".into());
                }
                5 => p.options.first_token_seconds = 601,
                6 => p.keys[0].weight = 1001,
                7 => p.keys[0].enabled = false,
                8 => p.options.patience_seconds = -2,
                9 => p.keys[0].proxy = Some("file:///sample-private".into()),
                10 => p.keys.push(p.keys[0].clone()),
                11 => {
                    p.headers.insert("bad name".into(), "sample-private".into());
                }
                12 => p.keys[0].off_until = Some("2028-12-01T01:02:03Z".into()),
                _ => {
                    p.name = "mutated".into();
                    return Err(Error::Invalid);
                }
            }
            Ok(())
        });
        assert_eq!(result.err().unwrap().kind(), &expected, "case {edit}");
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(Arc::ptr_eq(&store.snapshot(), &working));
    }
    fs::remove_file(home.path("p.bak")).unwrap();
    fs::create_dir(home.path("p.bak")).unwrap();
    assert_eq!(store.delete("a", &revision).err(), Some(Error::Backup));
    assert!(Arc::ptr_eq(&store.snapshot(), &working));
    assert_eq!(fs::read(&path).unwrap(), before);
    fs::remove_dir(home.path("p.bak")).unwrap();
    let edited = String::from_utf8(before)
        .unwrap()
        .replace("sample-one", "sample-manual");
    let result = store.update("a", &revision, |p| {
        p.name = "stale form".into();
        // Simulate a separate editor which does not observe the lock.
        fs::write(&path, &edited).unwrap();
        Ok(())
    });
    assert_eq!(result.err(), Some(Error::Conflict));
    assert_eq!(fs::read_to_string(&path).unwrap(), edited);
    assert!(Arc::ptr_eq(&store.snapshot(), &working));
}

#[test]
fn parent_revision_is_checked_under_lock_even_after_delete_and_recreate() {
    let home = TestSandbox::new();
    let path = home.path("p");
    let store = Arc::new(ProviderFile::create(&path).unwrap());
    let p = entry("a");
    let revision = rev(&store.insert(p.clone()).unwrap(), "a");
    let barrier = Arc::new(Barrier::new(2));
    let results = thread::scope(|s| {
        let (barrier, store, revision, home) = (&barrier, &store, &revision, &home);
        let threads = ["left", "right"].map(|label| {
            s.spawn(move || {
                barrier.wait();
                store.update("a", revision, |p| {
                    assert_eq!(
                        FileLock::take(&home.path("p.lock"), Duration::ZERO)
                            .unwrap_err()
                            .kind(),
                        std::io::ErrorKind::TimedOut
                    );
                    assert_eq!(&rev(&store.snapshot(), "a"), revision);
                    p.add_key(label, None)?;
                    Ok(())
                })
            })
        });
        threads.map(|t| t.join().unwrap())
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Err(Error::Conflict)))
            .count(),
        1
    );
    let set = store.snapshot();
    assert_eq!(set.get("a").unwrap().keys.len(), 2);
    assert_eq!(store.delete("a", &revision).err(), Some(Error::Conflict));
    let empty = store.delete("a", &rev(&set, "a")).unwrap();
    assert!(empty.providers.is_empty());
    assert_eq!(store.delete("a", &revision).err(), Some(Error::NotFound));
    let new = store.insert(p).unwrap();
    assert_ne!(rev(&new, "a"), revision);
    assert_eq!(
        store.update("a", &revision, |_| panic!()).err(),
        Some(Error::Conflict)
    );
}

#[test]
fn restoring_identical_fields_never_revives_a_stale_form() {
    let home = TestSandbox::new();
    let path = home.path("p");
    let store = ProviderFile::create(&path).unwrap();
    let first = store.insert(entry("a")).unwrap();
    let original = rev(&first, "a");
    let mut revision = original.clone();
    for enabled in [false, true] {
        let set = store
            .update("a", &revision, |p| {
                p.enabled = enabled;
                Ok(())
            })
            .unwrap();
        revision = rev(&set, "a");
    }
    assert_ne!(revision, original);
    assert_eq!(store.delete("a", &original).err(), Some(Error::Conflict));
    store.delete("a", &revision).unwrap();
    store.insert(first.get("a").unwrap().clone()).unwrap();
    let reopened = ProviderFile::open(&path).unwrap();
    assert_ne!(rev(&reopened.snapshot(), "a"), original);
    assert_eq!(
        reopened
            .update("a", &original, |_| panic!("stale form"))
            .err(),
        Some(Error::Conflict)
    );
}

#[tokio::test]
async fn independent_processes_keep_each_others_edits() {
    const WORKER: &str = "MOEPIE_PROVIDER_TEST_WORKER";
    if let Ok(id) = std::env::var(WORKER) {
        let store = ProviderFile::open(Path::new("p")).unwrap();
        for i in 0..10 {
            let revision = rev(&store.snapshot(), &id);
            store
                .update(&id, &revision, |p| {
                    p.models.push(format!("{id}-{i}"));
                    Ok(())
                })
                .unwrap();
        }
        return;
    }
    let home = TestSandbox::new();
    let path = home.path("p");
    let store = ProviderFile::create(&path).unwrap();
    let ids = ["a", "b", "c"];
    for id in ids {
        store.insert(entry(id)).unwrap();
    }
    let job = |id| {
        home.command(std::env::current_exe().unwrap())
            .args(["independent_processes_keep_each_others_edits", "--exact"])
            .env(WORKER, id)
            .output(Duration::from_secs(45))
    };
    let (a, b, c) = tokio::join!(job("a"), job("b"), job("c"));
    for output in [a, b, c] {
        let output = output.unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
    // This handle was opened before the children ran. Its next write must
    // start from their final updates, even without an intervening reload.
    store.insert(entry("after")).unwrap();
    let set = store.reload().unwrap();
    for id in ids {
        let expected: Vec<_> = (0..10).map(|i| format!("{id}-{i}")).collect();
        assert_eq!(set.get(id).unwrap().models, expected);
    }
}

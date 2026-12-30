use super::*;
use std::fs::TryLockError;

struct NoopLocate;
impl Locate for NoopLocate {
    fn locate(&self) -> Result<Option<PathBuf>> {
        Ok(None)
    }
}

struct NoopHost;
impl Host for NoopHost {
    fn available(&self, _: &Path) -> Result<u64> {
        Ok(u64::MAX)
    }
    fn startup(&self, _: &Path, _: Version) -> Result<Vec<u8>> {
        Ok(Vec::new())
    }
    fn stop(&self, _: &Path, _: Version, _: &[u8], _: Duration) -> Result<()> {
        Ok(())
    }
    fn restore(&self, _: &Path, _: Version, _: &[u8]) -> Result<()> {
        Ok(())
    }
    fn discard(&self, _: &Path, _: Version, _: &[u8]) -> Result<()> {
        Ok(())
    }
}

struct NoopProgress;
impl Progress for NoopProgress {
    fn stage(&self, _: Stage) {}
    fn usage(&self, _: u64, _: u64) {}
}

/// Mirror 0.1.x `internal/datamove/guard.go:Exclusive`: any locked `run-*`
/// file in `.moepie-runtime` signals an active process and defers migration.
fn legacy_guard_sees_active_process(root: &Path) -> bool {
    let runtime = root.join(RUNTIME);
    let Ok(entries) = fs::read_dir(runtime) else {
        return false;
    };
    for entry in entries {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("run-") {
            continue;
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(entry.path())
            .unwrap();
        match file.try_lock() {
            Ok(()) => file.unlock().unwrap(),
            Err(TryLockError::WouldBlock) => return true,
            Err(err) => panic!("unexpected lock probe error: {err}"),
        }
    }
    false
}

#[test]
fn cooperating_lease_still_excludes_legacy_migration_and_matches_run_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    // macOS may put the temporary directory behind a link such as /tmp.
    #[cfg(not(windows))]
    let base = base.canonicalize().unwrap();
    let home = base.join("home");
    let config = base.join("config");
    let beside = base.join("app");
    let root = config.join("moepie");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&beside).unwrap();
    let env = Environment {
        home,
        app_data: config.clone(),
        config,
        beside,
        docker: None,
    };
    let migration = Migration {
        source: &NoopLocate,
        host: &NoopHost,
        progress: &NoopProgress,
        credentials: None,
        steps: &[],
    };
    let lease = migration.admit(&env, &root, Data::Empty).unwrap();
    let names: Vec<String> = fs::read_dir(root.join(RUNTIME))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "gate")
        .collect();
    assert_eq!(names.len(), 1);
    assert!(
        names[0].starts_with("run-"),
        "0.1.x guard expects run- prefix: {}",
        names[0]
    );
    let token = names[0]
        .strip_prefix(COOPERATING)
        .expect("run-auth- prefix");
    assert_eq!(token.len(), 32);
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
    assert!(legacy_guard_sees_active_process(&root));
    assert_eq!(idle(&root), Err(Error::Busy));
    assert_eq!(legacy_idle(&root), Ok(()));
    drop(lease);
    assert!(!legacy_guard_sees_active_process(&root));
    assert_eq!(idle(&root), Ok(()));
    assert_eq!(legacy_idle(&root), Ok(()));
}

#[test]
fn legacy_idle_only_allows_32_hex_cooperating_leases() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let runtime = root.join(RUNTIME);
    fs::create_dir_all(&runtime).unwrap();

    for allowed in [
        "run-auth-0123456789abcdef0123456789abcdef",
        "run-auth-0123456789ABCDEF0123456789abcdef",
    ] {
        let path = runtime.join(allowed);
        let held = FileLock::take(&path, Duration::ZERO).unwrap();
        assert_eq!(legacy_idle(root), Ok(()), "should allow {allowed}");
        assert_eq!(
            idle(root),
            Err(Error::Busy),
            "migration still blocks {allowed}"
        );
        drop(held);
        fs::remove_file(&path).unwrap();
    }

    let blocked = [
        "run-0123456789abcdef0123456789abcdef",
        "run-20261229-235959",
        "run-auth-20261229-235959-0123456789ab",
        "run-auth-",
        "run-auth-0123456789abcdef0123456789abcde",
        "run-auth-0123456789abcdef0123456789abcdef0",
        "run-auth-0123456789abcdef0123456789abcdeg",
        "run-auth-0123456789abcdef-123456789abcdef",
        "run-auth-0123456789abcdef_123456789abcdef",
        "run-auth0123456789abcdef0123456789abcdef",
    ];
    for name in blocked {
        let path = runtime.join(name);
        let held = FileLock::take(&path, Duration::ZERO).unwrap();
        assert_eq!(legacy_idle(root), Err(Error::Busy), "must block {name}");
        drop(held);
        assert_eq!(
            legacy_idle(root),
            Ok(()),
            "stale unlocked {name} should pass"
        );
        fs::remove_file(&path).unwrap();
    }
}

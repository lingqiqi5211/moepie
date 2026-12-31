use std::{
    fs::{self, TryLockError},
    io::{self, ErrorKind},
    path::{Path, absolute},
    time::Duration,
};

use super::FileLock;

#[test]
fn a_failed_name_lookup_keeps_the_local_lock() {
    let path = Path::new("share/settings.lock");
    let full = absolute(path).unwrap();
    let resolved = absolute("volume/settings.lock").unwrap();
    let denied = |_: &Path| Err(io::Error::from(ErrorKind::PermissionDenied));
    let working = |_: &Path| Ok(resolved.clone());
    let first = FileLock::reserve(path, Duration::ZERO, denied).unwrap();
    assert_eq!(
        FileLock::reserve(&full, Duration::ZERO, working)
            .unwrap_err()
            .kind(),
        ErrorKind::TimedOut
    );
    drop(first);
    let second = FileLock::reserve(path, Duration::ZERO, working).unwrap();
    for other in [&full, &resolved] {
        let busy = FileLock::reserve(
            other,
            Duration::ZERO,
            |_| Err(ErrorKind::Unsupported.into()),
        );
        assert_eq!(busy.unwrap_err().kind(), ErrorKind::TimedOut);
    }
    drop(second);
    FileLock::reserve(&resolved, Duration::ZERO, denied).unwrap();
}

#[test]
fn protected_lock_detects_or_prevents_name_reuse() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.lock");
    let original = temp.path().join("original.lock");
    let guard = FileLock::take_protected(&path, Duration::ZERO, true).unwrap();
    assert!(guard.names_file(&path).unwrap());
    #[cfg(unix)]
    {
        fs::rename(&path, &original).unwrap();
        assert_eq!(
            guard.names_file(&path).unwrap_err().kind(),
            ErrorKind::NotFound
        );
        fs::write(&path, b"new object").unwrap();
        assert!(!guard.names_file(&path).unwrap());
        assert!(guard.names_file(&original).unwrap());
    }
    #[cfg(windows)]
    {
        let error = fs::rename(&path, &original).unwrap_err();
        assert!(matches!(error.raw_os_error(), Some(5 | 32 | 33)), "{error}");
        assert!(guard.names_file(&path).unwrap());
        drop(guard);
        fs::rename(&path, &original).unwrap();
    }
}

#[cfg(windows)]
#[test]
fn an_exclusive_creator_consumes_only_the_callers_lock_budget() {
    use std::{os::windows::fs::OpenOptionsExt, time::Instant};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("creating.lock");
    let creator = fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    // The system lock is probed by a caller that supplies its own wait loop.
    let start = Instant::now();
    let busy = FileLock::try_take_system(&path).unwrap_err();
    assert_eq!(busy.kind(), ErrorKind::TimedOut, "{:?}", start.elapsed());
    assert!(start.elapsed() < Duration::from_millis(450));
    let wait = Duration::from_millis(30);
    let start = Instant::now();
    let busy = FileLock::take(&path, wait).unwrap_err();
    assert_eq!(busy.kind(), ErrorKind::TimedOut);
    assert!(start.elapsed() >= wait);
    drop(creator);
    let held = FileLock::try_take_system(&path).unwrap();
    held.verify_system(&path).unwrap();
}

#[test]
fn a_protected_lookup_does_not_create_a_missing_parent_or_file() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("absent");
    let path = parent.join("marker.lock");
    assert_eq!(
        FileLock::take_protected(&path, Duration::ZERO, true)
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    assert!(!parent.exists());
    fs::create_dir(parent).unwrap();
    assert_eq!(
        FileLock::take_protected(&path, Duration::ZERO, false)
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    assert!(!path.exists());
}

#[test]
fn lockless_volumes_can_still_update() {
    let mut errors = vec![io::Error::from(ErrorKind::Unsupported)];
    #[cfg(unix)]
    errors.push(io::Error::from_raw_os_error(libc::ENOLCK));
    #[cfg(windows)]
    errors.push(io::Error::from_raw_os_error(50)); // ERROR_NOT_SUPPORTED
    for error in errors {
        let mut once = Some(error);
        assert!(
            !super::wait_for_lock(Duration::ZERO, || Err(TryLockError::Error(
                once.take().unwrap()
            )))
            .unwrap()
        );
    }
}

impl FileLock {
    // The reservation left by take_open when the mount lacks a lock service.
    pub(crate) fn process_only(path: &Path) -> Self {
        Self::reserve(path, Duration::ZERO, Path::canonicalize).unwrap()
    }
}

#[test]
fn a_process_only_reservation_does_not_grant_a_protected_system_lock() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("plugin-auth.json.commit.lock");
    fs::write(&path, b"lock identifier").unwrap();
    let guard = FileLock::process_only(&path);
    assert!(!guard.cross_process());
    assert_eq!(
        guard.verify_system(&path).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    assert_eq!(fs::read(&path).unwrap(), b"lock identifier");
    assert_eq!(
        FileLock::try_take_system(&path).unwrap_err().kind(),
        ErrorKind::TimedOut
    );
    drop(guard);
    let system = FileLock::try_take_system(&path).unwrap();
    assert!(system.cross_process());
    system.verify_system(&path).unwrap();
}

#[test]
fn permission_failures_and_contention_never_grant_a_write() {
    let err = super::wait_for_lock(Duration::ZERO, || {
        Err(TryLockError::Error(ErrorKind::PermissionDenied.into()))
    })
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::PermissionDenied);
    let err = super::wait_for_lock(Duration::ZERO, || Err(TryLockError::WouldBlock)).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TimedOut);
}

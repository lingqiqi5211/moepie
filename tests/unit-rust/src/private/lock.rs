use std::{
    fs::{self, TryLockError},
    io::{self, ErrorKind},
    path::{Path, absolute},
    time::Duration,
};

use super::{ExclusiveMarker, FileLock, StaleMarker};

#[cfg(windows)]
#[test]
fn only_windows_contention_keeps_a_failed_marker_attempt_pending() {
    for code in [32, 33] {
        let error = io::Error::from_raw_os_error(code);
        assert!(ExclusiveMarker::is_busy(&error));
    }
    assert!(!ExclusiveMarker::is_busy(&io::Error::from_raw_os_error(5)));
    assert!(ExclusiveMarker::is_busy(&ErrorKind::AlreadyExists.into()));
}

#[test]
fn a_fresh_auth_marker_is_left_for_its_writer() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("plugin-auth.json.lock");
    for owner in ["", "active"] {
        fs::write(&path, owner).unwrap();
        let result = ExclusiveMarker::try_take(path.clone());
        assert!(matches!(result, Err(ref err) if err.kind() == ErrorKind::AlreadyExists));
        assert_eq!(fs::read(&path).unwrap(), owner.as_bytes());
    }
}

#[test]
fn a_stale_auth_marker_cannot_remove_a_different_owner_with_the_same_timestamp() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("plugin-auth.json.lock");
    let old = std::time::SystemTime::now() - Duration::from_secs(11);
    let write = |owner| {
        let mut file = fs::File::create(&path).unwrap();
        std::io::Write::write_all(&mut file, owner).unwrap();
        file.set_modified(old).unwrap();
    };
    write(b"old-owner");
    let stale = StaleMarker::read(&path).unwrap();
    write(b"new-owner");
    assert_eq!(
        fs::metadata(&path).unwrap().modified().unwrap(),
        stale.modified
    );
    let error = stale.remove_if_unchanged(&path).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&path).unwrap(), b"new-owner");
}

#[test]
fn a_touched_auth_marker_is_no_longer_stale() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("plugin-auth.json.lock");
    let file = fs::File::create(&path).unwrap();
    file.set_modified(std::time::SystemTime::now() - Duration::from_secs(11))
        .unwrap();
    let stale = StaleMarker::read(&path).unwrap();
    file.set_modified(std::time::SystemTime::now()).unwrap();
    let error = stale.remove_if_unchanged(&path).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    assert!(path.is_file());
}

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

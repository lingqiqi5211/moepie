use std::{
    fs::TryLockError,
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

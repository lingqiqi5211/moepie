use std::{
    fs::TryLockError,
    io::{self, ErrorKind},
    time::Duration,
};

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

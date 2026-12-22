use std::{fs::TryLockError, io::ErrorKind, time::Duration};

#[test]
fn an_unsupported_file_lock_cannot_authorize_a_write() {
    let error = super::wait_for_lock(Duration::ZERO, || {
        Err(TryLockError::Error(ErrorKind::Unsupported.into()))
    })
    .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
}

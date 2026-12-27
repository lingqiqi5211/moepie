use super::*;
use crate::clock::{SystemClock, Timestamp};
use std::sync::atomic::{AtomicI64, Ordering};

struct Manual(AtomicI64);
impl Clock for Manual {
    fn now(&self) -> Timestamp {
        Timestamp::from_second(self.0.load(Ordering::SeqCst)).unwrap()
    }
}

#[tokio::test]
async fn dropped_directory_handle_can_be_reacquired_immediately() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("active.lock");
    for _ in 0..3 {
        let held = take(path.clone(), 10, Arc::new(SystemClock)).await.unwrap();
        held.lease.lock().unwrap().touch(&path).unwrap();
        held.check().unwrap();
        #[cfg(windows)]
        {
            assert!(fs::rename(&path, temp.path().join("replacement")).is_err());
            assert_eq!(fs::remove_dir(&path).unwrap_err().raw_os_error(), Some(32));
            held.check().unwrap();
        }
        drop(held);
        assert!(!path.exists());
    }
}

#[tokio::test]
async fn stale_lease_cannot_revive_or_release_a_successor() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.lock");
    let clock = Arc::new(Manual(AtomicI64::new(Timestamp::now().as_second())));
    let old = take(path.clone(), 10, clock.clone()).await.unwrap();
    clock.0.fetch_add(12, Ordering::SeqCst);
    assert_eq!(old.check(), Err(Error::Lock));
    assert_eq!(old.lease.lock().unwrap().touch(&path), Err(Error::Lock));
    // Even Windows must let the next owner in before the old guard drops.
    fs::remove_dir(&path).unwrap();
    let next = take(path.clone(), 10, Arc::new(SystemClock)).await.unwrap();
    clock.0.fetch_sub(12, Ordering::SeqCst);
    assert_eq!(old.lease.lock().unwrap().touch(&path), Err(Error::Lock));
    drop(old);
    next.check().unwrap();
    drop(next);
    assert!(!path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn new_directory_with_same_timestamp_is_not_ours() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("profile.lock");
    let old = take(path.clone(), 10, Arc::new(SystemClock)).await.unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    fs::rename(&path, temp.path().join("retired")).unwrap();
    fs::create_dir(&path).unwrap();
    fs::File::open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert_eq!(old.check(), Err(Error::Lock));
    drop(old);
    assert!(path.is_dir());
}

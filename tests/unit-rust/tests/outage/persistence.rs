use super::*;
use moepie_core::fs_store::FileLock;
use std::{mem::take, path::Path};
use tokio::{
    runtime::Builder,
    task::yield_now,
    time::{Instant, advance},
};

pub(super) fn flush(table: &mut RestTable, served: &mut Served, dir: &Path, at: Timestamp) {
    Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            let store = OutageStore::new(dir, take(table), take(served), move || at);
            store.shutdown().await.unwrap();
            store.with(|r, s| {
                *table = take(r);
                *served = take(s);
            });
        });
}

async fn until(ready: impl Fn() -> bool) {
    // Tokio time may be paused while the disk catches up, so count real time.
    let start = std::time::Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "writer did not reach expected state"
        );
        yield_now().await;
    }
}

#[test]
fn files_written_after_the_lock() {
    // Occupy the only blocking thread. The writer can copy but cannot write.
    Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let (release, wait) = std::sync::mpsc::channel();
            let blocked = tokio::task::spawn_blocking(move || wait.recv().unwrap());
            let store = OutageStore::new(dir, RestTable::default(), Served::default(), now);
            assert_eq!(store.next_write(now()), None);
            store.with(|r, s| {
                r.record(one(402, "out of credit").rest.unwrap(), now());
                s.note("a", now(), now() - secs(2));
            });
            until(|| store.next_write(now()).is_none()).await;
            assert!(!dir.join("rests.json").exists());
            store.with(|r, s| {
                assert_eq!(r.active(target(), now()).unwrap().until, now() + secs(1800));
                r.success(target(), now());
                assert!(r.needs_save());
                s.note("b", now(), now());
            });
            let mut stop = Box::pin(store.shutdown());
            assert!(futures_util::poll!(&mut stop).is_pending());
            for _ in 0..5 {
                yield_now().await;
            }
            assert!(futures_util::poll!(&mut stop).is_pending());
            assert_eq!(store.next_write(now()), Some(now()));
            release.send(()).unwrap();
            blocked.await.unwrap();
            stop.await.unwrap();
            assert_eq!(std::fs::read(dir.join("rests.json")).unwrap(), b"{}");
            let mut loaded = Served::default();
            loaded.load(dir, now()).unwrap();
            for id in ["a", "b"] {
                assert_eq!(loaded.last(id, now()), Some(now()));
            }
        });
}

#[tokio::test(start_paused = true)]
async fn retry_without_a_new_change() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let start = Instant::now();
    let path = dir.join("rests.json");
    std::fs::create_dir(&path).unwrap();
    let served_path = dir.join("served.json");
    std::fs::create_dir(&served_path).unwrap();
    // Wait for the writer to observe completion before checking the next deadline.
    let (finished, observed) = std::sync::mpsc::channel();
    let store = OutageStore::new(dir, RestTable::default(), Served::default(), move || {
        if served_path.is_file() {
            let _ = finished.send(());
        }
        now() + start.elapsed()
    });
    yield_now().await;
    store.with(|r, s| {
        r.record(one(402, "out of credit").rest.unwrap(), now());
        s.note("a", now(), now() - secs(2));
    });
    until(|| store.next_write(now()) == Some(now() + secs(2))).await;
    store.with(|r, s| {
        assert!(r.needs_save());
        assert_eq!(s.due(), Some(now() + secs(2)));
    });
    std::fs::remove_dir(&path).unwrap();
    std::fs::remove_dir(dir.join("served.json")).unwrap();
    advance(secs(1)).await;
    yield_now().await;
    assert_eq!(store.next_write(now()), Some(now() + secs(2)));
    assert!(!path.exists());
    advance(secs(1)).await;
    until(|| observed.try_recv().is_ok()).await;
    let mut loaded = RestTable::default();
    loaded.load(dir, |_| true, now()).unwrap();
    assert_eq!(
        loaded.active(target(), now()).unwrap().until,
        now() + secs(1800)
    );
    let mut served = Served::default();
    served.load(dir, now()).unwrap();
    assert_eq!(served.last("a", now()), Some(now()));
    assert_eq!(store.next_write(now()), None);
    // After recovery a new durable change must not inherit the old deadline.
    advance(secs(1)).await;
    store.with(|r, _| r.success(target(), now() + secs(3)));
    assert_eq!(store.next_write(now() + secs(3)), Some(now() + secs(3)));
    store.shutdown().await.unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"{}");
}

#[tokio::test(start_paused = true)]
async fn served_has_its_own_timer() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let start = Instant::now();
    let store = OutageStore::new(dir, RestTable::default(), Served::default(), move || {
        now() + start.elapsed()
    });
    yield_now().await;
    store.with(|_, s| s.note("p", now(), now()));
    assert_eq!(store.next_write(now()), Some(now() + secs(2)));
    advance(secs(1)).await;
    yield_now().await;
    assert!(!dir.join("served.json").exists());
    advance(secs(1)).await;
    until(|| dir.join("served.json").is_file()).await;
    let mut served = Served::default();
    served.load(dir, now()).unwrap();
    assert_eq!(served.last("p", now()), Some(now()));
    assert_eq!(store.next_write(now()), None);
    store.shutdown().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn shared_file_busy() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let _guard = FileLock::take(&dir.join("served.lock"), Duration::ZERO).unwrap();
    let store = OutageStore::new(dir, RestTable::default(), Served::default(), now);
    store.with(|_, s| s.note("a", now(), now()));
    assert_eq!(
        store.shutdown().await.unwrap_err().kind(),
        std::io::ErrorKind::TimedOut
    );
    assert!(!dir.join("served.json").exists());
}

#[tokio::test(start_paused = true)]
async fn shutdown_forces_retry_before_deadline() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join("rests.json");
    std::fs::create_dir(&path).unwrap();
    let store = OutageStore::new(dir, RestTable::default(), Served::default(), now);
    store.with(|r, _| r.record(one(402, "out of credit").rest.unwrap(), now()));
    until(|| store.next_write(now()) == Some(now() + secs(2))).await;
    store.with(|r, _| r.success(target(), now()));
    std::fs::remove_dir(&path).unwrap();
    store.shutdown().await.unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"{}");
}

//! One failure bucket shared by all remote peers. A negative filter lives
//! only until refill. It can reject a miss, never accept a credential.
use moepie_core::access::{KeyHints, KeyStore};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

const BURST: Duration = Duration::from_secs(50);
const REFILL: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Bucket {
    full: Option<Instant>,
    hints: Option<Arc<KeyHints>>,
}
impl Bucket {
    fn next(&mut self, now: Instant) -> Duration {
        let full = self.full.unwrap_or(now).min(now + BURST);
        self.full = Some(full);
        full.saturating_duration_since(now) + REFILL
    }
}
#[derive(Default)]
pub struct Throttle {
    bucket: Mutex<Bucket>,
    snapshots: Arc<tokio::sync::Mutex<()>>,
}

pub(super) enum Screen {
    Ordinary,
    Collect,
    Hit,
}

impl Throttle {
    // Once exhausted, a possible hit still requires a live check, but only
    // one reader needs to refresh the negative filter if that check fails.
    pub(super) fn try_snapshot(&self) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        self.snapshots.clone().try_lock_owned().ok()
    }
    // Carry the permit through the blocking read and back to record(). On
    // cancellation the worker or its unclaimed return value releases it.
    pub(super) async fn snapshot(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.snapshots.clone().lock_owned().await
    }
    /// The last permitted miss builds the filter from that same read. Do
    /// this even if it had no credentials, so a keyless burst cannot lock
    /// out real clients. Drop the lock before hashing input or reading files.
    pub(super) fn screen(
        &self,
        now: Instant,
        store: &KeyStore,
        keys: &[String],
    ) -> Result<Screen, super::Error> {
        let mut bucket = self.bucket.lock().unwrap_or_else(|e| e.into_inner());
        let debt = bucket.next(now);
        if debt <= BURST {
            bucket.hints = None;
            return Ok(if debt + REFILL > BURST {
                Screen::Collect
            } else {
                Screen::Ordinary
            });
        }
        let hints = bucket.hints.clone();
        drop(bucket);
        let reject = || super::Error::Throttled((debt - BURST).as_secs() + 1);
        if keys.is_empty() {
            return Err(reject());
        }
        match hints.and_then(|h| h.might_match(store, keys)) {
            None => Ok(Screen::Collect),
            Some(true) => Ok(Screen::Hit),
            Some(false) => Err(reject()),
        }
    }
    /// The stored instant is when the bucket will next be full. A rejected
    /// attempt does not push that instant out. Preserve Go's whole-second hint.
    pub fn failed(&self, now: Instant) -> Option<u64> {
        self.record(now, None)
    }
    pub(super) fn record(&self, now: Instant, snapshot: Option<KeyHints>) -> Option<u64> {
        let mut bucket = self.bucket.lock().unwrap_or_else(|e| e.into_inner());
        let debt = bucket.next(now);
        if let Some(hints) = snapshot {
            bucket.hints = Some(Arc::new(hints));
        }
        if debt > BURST {
            return Some((debt - BURST).as_secs() + 1);
        }
        bucket.full = Some(now + debt);
        None
    }
}

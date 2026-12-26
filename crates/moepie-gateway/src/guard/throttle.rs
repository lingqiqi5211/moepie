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
    issued: u64,
    published: u64,
}
impl Bucket {
    fn next(&mut self, now: Instant) -> Duration {
        let full = self.full.unwrap_or(now).min(now + BURST);
        self.full = Some(full);
        full.saturating_duration_since(now) + REFILL
    }
    fn ticket(&mut self) -> u64 {
        self.issued += 1;
        self.issued
    }
}
#[derive(Default)]
pub struct Throttle(Mutex<Bucket>);

impl Throttle {
    /// The last permitted miss builds the filter from that same read. Do
    /// this even if it had no credentials, so a keyless burst cannot lock
    /// out real clients. Drop the lock before hashing input or reading files.
    pub(super) fn screen(
        &self,
        now: Instant,
        store: &KeyStore,
        keys: &[String],
    ) -> Result<Option<u64>, super::Error> {
        let mut bucket = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let debt = bucket.next(now);
        if debt <= BURST {
            bucket.hints = None;
            return Ok((debt + REFILL > BURST).then(|| bucket.ticket()));
        }
        let ticket = bucket.ticket();
        let hints = bucket.hints.clone();
        drop(bucket);
        if keys.is_empty() || hints.is_some_and(|h| h.excludes(store, keys)) {
            return Err(super::Error::Throttled((debt - BURST).as_secs() + 1));
        }
        Ok(Some(ticket))
    }
    /// The stored instant is when the bucket will next be full. A rejected
    /// attempt does not push that instant out. Preserve Go's whole-second hint.
    pub fn failed(&self, now: Instant) -> Option<u64> {
        self.record(now, None)
    }
    pub(super) fn record(&self, now: Instant, snapshot: Option<(u64, KeyHints)>) -> Option<u64> {
        let mut bucket = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let debt = bucket.next(now);
        // Failure accounting follows completion order. The filter must not.
        if let Some((ticket, hints)) = snapshot
            && ticket > bucket.published
        {
            bucket.published = ticket;
            bucket.hints = Some(Arc::new(hints));
        }
        if debt > BURST {
            return Some((debt - BURST).as_secs() + 1);
        }
        bucket.full = Some(now + debt);
        None
    }
}

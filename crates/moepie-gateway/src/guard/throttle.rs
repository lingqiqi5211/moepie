//! One token bucket shared across all peers, including proxy connections.
//! There is no per-IP allocation and nothing to evict or persist.
use std::{sync::Mutex, time::Duration};
use tokio::time::Instant;

const BURST: Duration = Duration::from_secs(50);

#[derive(Default)]
pub struct Throttle(Mutex<Option<Instant>>);

impl Throttle {
    /// The stored instant is when the bucket will next be full. A rejected
    /// attempt does not push that instant out. Preserve Go's whole-second hint.
    pub fn failed(&self, now: Instant) -> Option<u64> {
        let mut full = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let debt = full.unwrap_or(now).saturating_duration_since(now) + Duration::from_secs(1);
        if debt > BURST {
            return Some((debt - BURST).as_secs() + 1);
        }
        *full = Some(now + debt);
        None
    }
}

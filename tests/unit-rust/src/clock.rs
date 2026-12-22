use std::sync::Mutex;

use jiff::{SignedDuration, Timestamp};
use moepie_core::clock::Clock;

/// A clock that stands still until told otherwise.
pub struct ManualClock(Mutex<Timestamp>);

impl ManualClock {
    /// `at` as in `2026-12-22T00:00:00Z`.
    pub fn at(at: &str) -> Self {
        Self(Mutex::new(at.parse().expect("a time with its zone")))
    }

    pub fn advance(&self, by: SignedDuration) {
        *self.0.lock().unwrap() += by;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().unwrap()
    }
}

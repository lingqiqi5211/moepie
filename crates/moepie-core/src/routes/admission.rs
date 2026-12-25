//! Per-identity concurrency and rolling RPM reservations.
use std::{collections::HashMap, time::Duration};
use tokio::time::Instant;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Limits {
    pub concurrency: usize,
    pub queue: usize,
    pub wait: Duration,
    pub rpm: usize,
}
impl Limits {
    pub fn checked(
        _provider: Option<i32>,
        _plugin: i32,
        _account: Option<i32>,
        _queue: i32,
        _wait_secs: i32,
        _rpm: i32,
    ) -> Result<Self, Refusal> {
        unimplemented!()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("invalid request limits")]
    Invalid,
    #[error("queue full")]
    Full,
    #[error("waited too long for a slot")]
    Timeout { waited: Duration },
    #[error("requests per minute limit exceeded")]
    Rpm {
        limit: usize,
        after: Duration,
        wait: Duration,
    },
}
impl Refusal {
    pub fn retry_after(self) -> u64 {
        unimplemented!()
    }
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Lane {
    pub busy: usize,
    pub waiting: usize,
    pub limit: usize,
}

#[derive(Clone)]
pub struct Admission {}

#[must_use = "hold until the response stream ends"]
pub struct Permit {
    pub queued: Duration,
    pub rpm_wait: Duration,
}

pub struct Alternative<'a> {
    pub provider: &'a str,
    pub who: &'a str,
    pub reserve: bool,
}

impl Admission {
    /// Supply the runtime's monotonic clock, in the same domain as sleep_until.
    pub fn new(_now: fn() -> Instant) -> Self {
        unimplemented!()
    }
    /// Configure once per identity and on change, including while requests wait.
    pub fn configure(&self, _who: &str, _limits: Limits) {
        unimplemented!()
    }
    pub fn lanes(&self) -> HashMap<String, Lane> {
        unimplemented!()
    }
    pub fn rpm_used(&self, _who: &str) -> usize {
        unimplemented!()
    }
    pub fn ready(&self, _who: &str) -> bool {
        unimplemented!()
    }
    pub fn alternative(
        &self,
        _candidates: &[Alternative<'_>],
        _index: usize,
        _group: bool,
        _gave: bool,
    ) -> Option<usize> {
        unimplemented!()
    }
    /// Acquire a lane, then pay for the first transport call.
    pub async fn acquire(&self, _provider: &str, _who: &str) -> Result<Permit, Refusal> {
        unimplemented!()
    }
    /// Meter calls outside a planned attempt, including token counts.
    pub async fn meter(&self, _who: &str) -> Result<Duration, Refusal> {
        unimplemented!()
    }
}
impl Permit {
    /// Call for each actual transport request. The first matching one is prepaid.
    pub async fn charge(&self, _provider: &str, _who: &str) -> Result<Duration, Refusal> {
        unimplemented!()
    }
}

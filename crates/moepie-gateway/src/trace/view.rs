use super::*;
use std::time::Duration;
#[derive(Clone, Debug, Serialize)]
pub struct Active {
    pub id: u64,
    pub started: String,
    pub agent: String,
    pub model: String,
    pub provider: String,
    pub phase: String,
    pub ms: u64,
    pub route: Option<u64>,
}
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Busy {
    pub requests: usize,
    pub codex: usize,
    pub last_ms: Option<i64>,
    pub codex_last_ms: Option<i64>,
}
#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub seq: u64,
    pub routes: Vec<Route>,
    pub ids: Vec<u64>,
    pub totals: Totals,
}
#[derive(Debug, Serialize)]
pub struct Latest {
    pub seq: u64,
    pub route: Option<SessionRoute>,
}
#[derive(Debug, Serialize)]
pub struct SessionRoute {
    pub id: u64,
    pub time: String,
    pub asked: String,
    pub asked_effort: String,
    pub asked_tier: String,
    pub kind: String,
    pub group: String,
    pub rule: usize,
    pub model: String,
    pub effort: String,
    pub tier: String,
    pub tier_served: String,
    pub served: String,
    pub tries: Vec<RouteTry>,
    pub done: bool,
    pub status: u16,
    pub error: Option<Failure>,
    pub ms: u64,
    pub ttft_ms: u64,
}
#[derive(Debug, Serialize)]
pub struct RouteTry {
    pub model: String,
    pub effort: String,
    pub tier: String,
    pub tier_served: String,
    pub done: bool,
    pub status: u16,
    pub fail: Option<Failure>,
    pub ms: u64,
}
impl Trace {
    pub fn active(&self, _reader: Reader<'_>) -> Result<Vec<Active>, Denied> {
        unimplemented!()
    }
    pub fn snapshot(&self, _reader: Reader<'_>, _after: u64) -> Result<Snapshot, Denied> {
        unimplemented!()
    }
    pub async fn poll(
        &self,
        _reader: Reader<'_>,
        _after: u64,
        _wait: Duration,
    ) -> Result<Snapshot, Denied> {
        unimplemented!()
    }
    pub async fn latest(
        &self,
        _reader: Reader<'_>,
        _session: &str,
        _after: u64,
        _wait: Duration,
    ) -> Result<Latest, Denied> {
        unimplemented!()
    }
}

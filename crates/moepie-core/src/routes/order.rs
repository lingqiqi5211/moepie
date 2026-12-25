use super::{Samples, Speed};
use crate::pricing::Rates;
use jiff::Timestamp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Peek,
    Advance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    Smart,
    Ordered,
    Rotate,
    LeastUsed,
    Pace,
    Weighted,
    FreeFirst,
    Fastest,
    Cheapest,
    Drain,
}

impl Strategy {
    pub fn builtin(_routing: &str) -> Option<Self> {
        unimplemented!()
    }
    pub fn exact(self) -> bool {
        unimplemented!()
    }
    pub fn spent_share(self) -> f64 {
        unimplemented!()
    }
}

/// Strategy inputs for one route. Use an opaque routing identity, never a secret.
#[derive(Clone, Debug, Default)]
pub struct Seat {
    pub key: String,
    pub known: bool,
    pub learns: bool,
    pub used: f64,
    pub soon: Vec<Option<Timestamp>>,
    pub unreached: usize,
    pub lapse: Option<Timestamp>,
    pub pace: f64,
    pub weight: i32,
    pub resting: bool,
    pub spent: bool,
    pub tokens: f64,
    pub free: bool,
    pub credits: bool,
    pub speed: Speed,
    pub wallet: Option<(String, f64)>,
    pub price: Option<Rates>,
}

#[derive(Clone, Debug, Default)]
pub struct Order {
    pub indices: Vec<usize>,
    /// Some if the request counted towards probing. True on the probe itself.
    pub probe: Option<bool>,
}

/// Share one instance across requests. All operations are synchronous.
#[derive(Default)]
pub struct Scheduler {
    pub samples: Samples,
    pub rotation_off: bool,
}

impl Scheduler {
    pub fn order(
        &mut self,
        _pool: &str,
        _strategy: Strategy,
        _seats: &[Seat],
        _mode: Mode,
    ) -> Order {
        unimplemented!()
    }
    pub fn forget(&mut self, _pools: &[&str]) {
        unimplemented!()
    }
    pub fn drained(&mut self, _key: &str) {
        unimplemented!()
    }
    pub fn move_round(&mut self, _pool: &str, _picked: &str, _kept: &str) {
        unimplemented!()
    }
    pub fn probe_kept(&mut self, _pool: &str, _probed: bool) {
        unimplemented!()
    }
}

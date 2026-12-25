use super::{Samples, Speed};
use crate::pricing::Rates;
use jiff::Timestamp;
use std::collections::{HashMap, HashSet};
mod rank;

const PROBE_EVERY: usize = 5;
const USED_SHARE: f64 = 98.;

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
    pub fn builtin(routing: &str) -> Option<Self> {
        Some(match routing {
            "" => Self::Smart,
            "order" => Self::Ordered,
            "rotate" => Self::Rotate,
            "usage" => Self::LeastUsed,
            "pace" => Self::Pace,
            "weight" => Self::Weighted,
            "free" => Self::FreeFirst,
            "fast" => Self::Fastest,
            "cheap" => Self::Cheapest,
            "drain" => Self::Drain,
            _ => return None,
        })
    }
    pub fn exact(self) -> bool {
        matches!(self, Self::Ordered | Self::Drain)
    }
    pub fn spent_share(self) -> f64 {
        if self.exact() { 100. } else { USED_SHARE }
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
    states: HashMap<String, State>,
    pub(super) sunk: HashMap<String, Sunk>,
    pub(super) sequence: u64,
    pub(super) next_sweep: usize,
}

pub(super) struct Sunk {
    pub sequence: u64,
    pub at: Timestamp,
    pub seen: Timestamp,
}

#[derive(Default, Clone)]
struct State {
    turn: usize,
    probe_count: usize,
    probe_turn: usize,
    drain: String,
    past: bool,
    current: HashMap<String, i64>,
    last: String,
    total: i64,
}

impl State {
    fn drain(&mut self, seats: &[Seat]) -> usize {
        let spent = |s: &Seat| s.spent || s.known && s.used >= Strategy::Drain.spent_share();
        let at = match seats
            .iter()
            .position(|s| !s.key.is_empty() && s.key == self.drain)
        {
            None => seats.iter().position(|s| !spent(s)).unwrap_or(0),
            Some(i) if self.past || spent(&seats[i]) => (1..seats.len())
                .map(|k| (i + k) % seats.len())
                .find(|&j| !spent(&seats[j]))
                .unwrap_or(i),
            Some(i) => i,
        };
        self.drain.clone_from(&seats[at].key);
        self.past = false;
        at
    }

    fn weighted(&mut self, seats: &[Seat]) -> usize {
        let live: HashSet<_> = seats.iter().map(|s| s.key.as_str()).collect();
        self.current.retain(|k, _| live.contains(k.as_str()));
        let mut total = 0;
        let mut best: Option<usize> = None;
        for (i, s) in seats.iter().enumerate().filter(|(_, s)| !s.resting) {
            let weight = i64::from(s.weight.max(1));
            *self.current.entry(s.key.clone()).or_default() += weight;
            total += weight;
            if best.is_none_or(|j| self.current[&s.key] > self.current[&seats[j].key]) {
                best = Some(i);
            }
        }
        let Some(i) = best else {
            return 0;
        };
        self.last.clone_from(&seats[i].key);
        self.total = total;
        *self.current.entry(self.last.clone()).or_default() -= total;
        i
    }

    fn fastest(&mut self, seats: &[Seat], order: &mut Order) {
        let turns = rank::fastest(seats, &mut order.indices);
        if turns.is_empty() {
            return;
        }
        self.probe_count += 1;
        let probe = self.probe_count >= PROBE_EVERY;
        order.probe = Some(probe);
        if probe {
            let at = turns.start + self.probe_turn % turns.len();
            order.indices[..=at].rotate_right(1);
            self.probe_count = 0;
            self.probe_turn = self.probe_turn.wrapping_add(1);
        }
    }
}

impl Scheduler {
    pub(super) fn strategy(&self, routing: &str) -> Strategy {
        if self.rotation_off && !routing.is_empty() {
            Strategy::Ordered
        } else {
            Strategy::builtin(routing).unwrap_or(Strategy::Ordered)
        }
    }
    pub fn order(&mut self, pool: &str, strategy: Strategy, seats: &[Seat], mode: Mode) -> Order {
        use Strategy::*;
        let mut out = Order {
            indices: (0..seats.len()).collect(),
            probe: None,
        };
        if seats.is_empty() || (self.rotation_off && strategy != Smart) {
            return out;
        }
        let mut copy;
        let ids = &mut out.indices;
        match strategy {
            Ordered => (),
            FreeFirst => ids.sort_by_key(|&i| !seats[i].free),
            Cheapest => rank::cheapest(seats, ids),
            Smart | LeastUsed | Pace => rank::allowances(strategy, seats, ids),
            _ => {
                let st = if mode == Mode::Peek {
                    copy = self.states.get(pool).cloned().unwrap_or_default();
                    &mut copy
                } else {
                    self.states.entry(pool.into()).or_default()
                };
                match strategy {
                    Rotate => {
                        ids.rotate_left(st.turn % seats.len());
                        st.turn = st.turn.wrapping_add(1);
                    }
                    Drain => ids.rotate_left(st.drain(seats)),
                    Weighted => ids[..=st.weighted(seats)].rotate_right(1),
                    Fastest => st.fastest(seats, &mut out),
                    _ => unreachable!(),
                }
            }
        }
        out
    }
    pub fn forget(&mut self, pools: &[&str]) {
        if pools.is_empty() {
            self.states.clear();
        }
        for &p in pools {
            self.states.remove(p);
        }
    }
    pub fn drained(&mut self, key: &str) {
        for state in self.states.values_mut().filter(|s| s.drain == key) {
            state.past = true;
        }
    }
    pub fn move_round(&mut self, pool: &str, picked: &str, kept: &str) {
        let Some(st) = self.states.get_mut(pool) else {
            return;
        };
        if st.last == picked && st.current.contains_key(kept) {
            *st.current.entry(picked.into()).or_default() += st.total;
            *st.current.entry(kept.into()).or_default() -= st.total;
            st.last = kept.into();
        }
    }
    pub fn probe_kept(&mut self, pool: &str, probed: bool) {
        let Some(st) = self.states.get_mut(pool) else {
            return;
        };
        if probed {
            st.probe_turn = st.probe_turn.saturating_sub(1);
            st.probe_count = st.probe_count.max(PROBE_EVERY - 1);
        } else {
            st.probe_count = st.probe_count.saturating_sub(1);
        }
    }
}

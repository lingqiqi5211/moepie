use crate::usage::{CompletedCall, Decode};
use jiff::Timestamp;
use std::collections::HashMap;

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/route_history.rs"]
mod tests;

fn age(now: Timestamp, then: Timestamp) -> f64 {
    (now.as_nanosecond() - then.as_nanosecond()) as f64 / 1e9
}

#[derive(Clone, Copy)]
struct Average {
    value: f64,
    weight: f64,
    at: Timestamp,
}
impl Average {
    fn add(previous: Option<Self>, value: f64, now: Timestamp) -> Self {
        let Some(old) = previous else {
            return Self {
                value,
                weight: 1.,
                at: now,
            };
        };
        let w = old.weight * (-age(now, old.at).max(0.) / 1200.).exp2();
        Self {
            value: (old.value * w + value) / (w + 1.),
            weight: w + 1.,
            at: now,
        }
    }
    fn fresh(self, now: Timestamp) -> bool {
        age(now, self.at) <= 3600.
    }
}
struct Reading {
    first: Average,
    pace: Option<Average>,
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct Speed {
    pub ttft_ms: f64,
    pub tps: f64,
}
impl Speed {
    pub fn estimate_ms(self, median_tps: f64) -> f64 {
        let rate = if self.tps > 0. { self.tps } else { median_tps };
        self.ttft_ms + if rate > 0. { 200_000. / rate } else { 0. }
    }
}

#[derive(Default)]
pub struct Samples {
    speeds: HashMap<String, Reading>,
    usage: HashMap<String, (f64, Timestamp)>,
    next_sweep: usize,
}
pub struct Timing {
    pub ttft_ms: i64,
    pub decode: Option<Decode>,
}

impl Samples {
    /// TTFT and throughput age separately. A burst may tell only TTFT.
    pub fn note(&mut self, key: &str, model: &str, timing: Timing, now: Timestamp) {
        let Timing { ttft_ms, decode } = timing;
        if ttft_ms <= 0 {
            return;
        }
        let id = format!("{key}/{model}");
        let old = self.speeds.get(&id);
        let first = Average::add(old.map(|r| r.first), ttft_ms as f64, now);
        let mut pace = old.and_then(|r| r.pace);
        if let Some(d) = decode.filter(|d| d.tokens > 0 && d.ms > 0) {
            pace = Some(Average::add(
                pace,
                d.tokens as f64 * 1000. / d.ms as f64,
                now,
            ));
        }
        if old.is_none() && self.speeds.len() >= 4096 {
            self.speeds.retain(|_, r| r.first.fresh(now));
        }
        self.speeds.insert(id, Reading { first, pace });
    }
    pub fn completed(&mut self, key: &str, model: &str, call: &CompletedCall, now: Timestamp) {
        self.note(
            key,
            model,
            Timing {
                ttft_ms: call.record().ttft_ms,
                decode: call.decode(),
            },
            now,
        );
    }
    pub fn speed(&self, key: &str, model: &str, now: Timestamp) -> Speed {
        let Some(r) = self
            .speeds
            .get(&format!("{key}/{model}"))
            .filter(|r| r.first.fresh(now))
        else {
            return Speed::default();
        };
        Speed {
            ttft_ms: r.first.value,
            tps: r.pace.filter(|a| a.fresh(now)).map_or(0., |a| a.value),
        }
    }
    pub fn served(&mut self, key: &str, tokens: i64, now: Timestamp) {
        if self.usage.len() >= self.next_sweep.max(super::HISTORY_BATCH)
            && !self.usage.contains_key(key)
        {
            // Even a tiny positive count can break a tie in LeastUsed.
            self.usage
                .retain(|_, &mut (n, at)| decayed(n, at, now) > 0.);
            self.next_sweep = self.usage.len() + super::HISTORY_BATCH;
        }
        let n = self.tokens(key, now) + tokens.max(1) as f64;
        self.usage.insert(key.into(), (n, now));
    }
    pub fn tokens(&self, key: &str, now: Timestamp) -> f64 {
        self.usage
            .get(key)
            .map_or(0., |&(n, at)| decayed(n, at, now))
    }
}

fn decayed(n: f64, at: Timestamp, now: Timestamp) -> f64 {
    n * (-age(now, at).max(0.) / 3600.).exp2()
}

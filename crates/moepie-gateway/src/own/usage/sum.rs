use moepie_core::usage::Row;
use serde_json::{Value, json};
use std::collections::BTreeMap as Map;
#[derive(Default)]
pub(super) struct Sum {
    calls: i64,
    errors: i64,
    input: i64,
    output: i64,
    read: i64,
    write: i64,
    reasoning: i64,
    cost: f64,
    unpriced: i64,
    extra: Map<&'static str, i64>,
}
impl Sum {
    pub(super) fn add(&mut self, row: &Row, swapped: bool) {
        let r = &row.record;
        if r.is_rejected() || matches!(r.source.as_str(), "probe" | "mcp" | "search") {
            return;
        }
        self.calls += i64::from(!r.handed_on);
        self.errors += i64::from(r.failed() && !r.handed_on);
        self.input += r.input;
        self.output += r.output;
        self.read += r.cache_read;
        self.write += r.cache_write;
        self.reasoning += r.reasoning;
        self.cost += row.charge.cost_usd.unwrap_or_default();
        self.unpriced += i64::from(row.charge.cost_usd.is_none() && (r.input > 0 || r.output > 0));
        let timed = !r.failed() && r.ttft_ms > 0;
        let decode = row.decode.as_ref().filter(|_| timed);
        for (k, v) in [
            ("cache_write_1h", r.cache_write_1h),
            ("ttft_ms", if timed { r.ttft_ms } else { 0 }),
            ("timed", i64::from(timed)),
            (
                "loops",
                i64::from(!r.handed_on && r.failed() && r.err_type == "reply_loop"),
            ),
            ("cache_unknown_calls", i64::from(r.cache_unknown)),
            (
                "cache_unknown",
                if r.cache_unknown {
                    r.input + r.cache_read + r.cache_write
                } else {
                    0
                },
            ),
            (
                "retried",
                i64::from(!r.handed_on && !r.failed() && r.tries > 1),
            ),
            ("swaps", i64::from(swapped)),
            ("up_bytes", r.up_bytes),
            ("down_bytes", r.down_bytes),
            ("decode_ms", decode.map_or(0, |d| d.ms)),
            ("decode_out", decode.map_or(0, |d| d.tokens)),
            ("decode_n", i64::from(decode.is_some())),
        ] {
            if v != 0 {
                *self.extra.entry(k).or_default() += v
            }
        }
    }
    pub(super) fn calls(&self) -> i64 {
        self.calls
    }
    pub(super) fn cost(&self) -> f64 {
        self.cost
    }
    pub(super) fn merge(&mut self, other: &Self) {
        self.calls += other.calls;
        self.errors += other.errors;
        self.input += other.input;
        self.output += other.output;
        self.read += other.read;
        self.write += other.write;
        self.reasoning += other.reasoning;
        self.cost += other.cost;
        self.unpriced += other.unpriced;
        for (&k, n) in &other.extra {
            *self.extra.entry(k).or_default() += n;
        }
    }
    pub(super) fn part(&self) -> Value {
        let mut v = json!({"calls":self.calls,"tokens":self.tokens(),"cost":self.cost});
        for &k in &[
            "timed",
            "ttft_ms",
            "decode_ms",
            "decode_out",
            "up_bytes",
            "down_bytes",
        ] {
            if let Some(n) = self.extra.get(k) {
                v[k] = json!(n)
            }
        }
        v
    }
    pub(super) fn io_tokens(&self) -> i64 {
        self.input + self.output
    }
    pub(super) fn tokens(&self) -> i64 {
        self.io_tokens() + self.read + self.write
    }
    pub(super) fn value(&self) -> Value {
        let mut v = json!({"calls":self.calls,"errors":self.errors,"input":self.input,"output":self.output,"cache_read":self.read,"cache_write":self.write,"reasoning":self.reasoning,"cost":self.cost,"unpriced":self.unpriced});
        for (k, n) in &self.extra {
            v[*k] = json!(n)
        }
        v
    }
}

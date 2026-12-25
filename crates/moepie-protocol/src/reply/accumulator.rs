use super::usage;
use crate::{Protocol, ir::Usage};
use serde_json::Value;

/// One attempt, one wire protocol. Feed provider counter objects, including
/// those attached to a refusal or sent separately from the final text.
#[derive(Default)]
pub struct UsageAccumulator {
    raw: Usage,
    protocol: Option<Protocol>,
}

impl UsageAccumulator {
    pub fn update(&mut self, protocol: Protocol, counters: &Value) {
        self.observe(protocol, counters);
    }

    // Chat and Responses decoders can forward partial counters. Messages
    // and Gemini need the aggregate to compute their inclusive totals.
    pub(super) fn observe(&mut self, protocol: Protocol, counters: &Value) -> Usage {
        if !counters.is_object() {
            return self.snapshot();
        }
        self.protocol = Some(protocol);
        let mut next = usage::read(counters, protocol);
        // Some relays zero-fill unused counters on output deltas.
        for (value, prior) in [
            (&mut next.input, self.raw.input),
            (&mut next.output, self.raw.output),
            (&mut next.reasoning, self.raw.reasoning),
            (&mut next.cache_read, self.raw.cache_read),
            (&mut next.cache_write, self.raw.cache_write),
            (&mut next.cache_write_1h, self.raw.cache_write_1h),
        ] {
            if *value == Some(0) && prior.is_some() {
                *value = None;
            }
        }
        self.raw.update(next);
        match protocol {
            Protocol::Messages | Protocol::Gemini => self.snapshot(),
            _ => next,
        }
    }

    /// Input includes cache reads and fills exactly once.
    pub fn snapshot(&self) -> Usage {
        let mut u = self.raw;
        if self.protocol == Some(Protocol::Gemini) {
            u.output = u.output.or(u.reasoning).map(|_| {
                u.output
                    .unwrap_or_default()
                    .saturating_add(u.reasoning.unwrap_or_default())
            });
        }
        if self.protocol == Some(Protocol::Messages) {
            u.input = Some(
                u.input
                    .unwrap_or_default()
                    .saturating_add(u.cache_read.unwrap_or_default())
                    .saturating_add(u.cache_write.unwrap_or_default()),
            );
        }
        u
    }
}

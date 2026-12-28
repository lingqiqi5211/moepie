use super::runs::Cancel;
use moepie_core::accounts::{
    Error,
    claude::{Limit, Run},
};

/// Stamp at the driver as it reads the sample, before queuing it. The turn
/// belongs to this process, and the sequence is ordered within that turn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Sample {
    pub turn: u64,
    pub sequence: u64,
}

#[derive(Default)]
pub(super) struct Limits {
    current: Option<Turn>,
}

struct Turn {
    id: u64,
    last: Option<u64>,
}

impl Limits {
    pub(super) fn begin(&mut self, turn: u64) {
        self.current = Some(Turn {
            id: turn,
            last: None,
        });
    }

    pub(super) fn finish(&mut self) {
        self.current = None;
    }

    pub(super) fn observe(
        &mut self,
        sample: Sample,
        limits: &[Limit<'_>],
        cancel: &Cancel,
        run: &Run,
    ) -> Result<bool, Error> {
        if limits.is_empty() {
            return Ok(false);
        }
        self.publish(sample, cancel, || run.observe_limits(limits))
    }

    fn publish<E>(
        &mut self,
        sample: Sample,
        cancel: &Cancel,
        store: impl FnOnce() -> Result<(), E>,
    ) -> Result<bool, E> {
        let Some(turn) = &mut self.current else {
            return Ok(false);
        };
        if turn.id != sample.turn || turn.last.is_some_and(|last| sample.sequence <= last) {
            return Ok(false);
        }
        let Some(stored) = cancel.while_live(store) else {
            return Ok(false);
        };
        stored?;
        turn.last = Some(sample.sequence);
        Ok(true)
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_limits.rs"]
mod tests;

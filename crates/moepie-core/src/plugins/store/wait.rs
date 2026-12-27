//! One schedule per serving runtime. Every package may replace the same Bun,
//! but a newly discovered update does not inherit an older package's deadline.
use super::*;
use tokio::time::Instant;

const HOLD: Duration = Duration::from_secs(12 * 3600);
const MIN_LOOK: Duration = Duration::from_secs(300);

#[derive(Default)]
pub struct UpdateWait {
    since: BTreeMap<String, Instant>,
}
impl UpdateWait {
    pub fn defer(&mut self, spec: &str, quiet_in: Duration) -> bool {
        if quiet_in.is_zero()
            || self
                .since
                .get(spec)
                .is_some_and(|first| first.elapsed() >= HOLD)
        {
            self.forget(spec);
            return false;
        }
        self.since
            .entry(spec.to_owned())
            .or_insert_with(Instant::now);
        true
    }
    pub fn forget(&mut self, spec: &str) {
        self.since.remove(spec);
    }
    pub(super) fn retain(&mut self, entries: &[Entry]) {
        self.since.retain(|spec, _| {
            entries
                .iter()
                .any(|entry| entry.spec == *spec && entry.automatic())
        });
    }
    pub fn next_look(&self, every: Duration, quiet_in: Duration) -> Duration {
        let Some(first) = self.since.values().min() else {
            return every;
        };
        let until = HOLD.saturating_sub(first.elapsed());
        let quiet = if quiet_in.is_zero() { every } else { quiet_in };
        until.min(quiet).max(MIN_LOOK).min(every)
    }
}

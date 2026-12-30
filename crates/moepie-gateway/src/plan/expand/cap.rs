//! Check a configured cap against an account's model-specific usage.
use super::*;

impl Cap {
    pub(super) fn check(
        &self,
        slot: &mut Slot,
        allowance: Option<&Allowance>,
        (model, now): (&str, Timestamp),
        recover: bool,
    ) {
        let limited =
            (1..100).contains(&self.percent) || self.windows.values().any(|n| (1..100).contains(n));
        if self.no_credits && !self.unread.is_empty() {
            slot.exclude(Skip::Capped, CREDITS_UNREAD);
            return;
        }
        let no_credits = self.no_credits && !recover;
        if !no_credits && (!limited || slot.free) {
            return;
        }
        let mut unknown = false;
        let mut capped = false;
        let mut exhausted = false;
        let mut reading = Allowance::default();
        for limit in allowance.into_iter().flat_map(|a| &a.limits) {
            let percent = self
                .windows
                .get(&limit.name.trim().to_lowercase())
                .copied()
                .filter(|n| *n > 0)
                .unwrap_or(self.percent);
            let credits = slot.free || !(1..100).contains(&percent);
            if credits && !no_credits {
                continue;
            }
            let threshold = if credits { 100 } else { percent };
            if limit.used < f64::from(threshold) {
                continue;
            }
            // Delegate expiry and per-model matching to the allowance module.
            reading.limits.clear();
            reading.limits.push(limit.clone());
            let used = reading.for_model(model, now).0;
            if used < f64::from(threshold) {
                continue;
            }
            capped |= !credits;
            exhausted |= used >= 100.;
            if slot.window.is_none_or(|(u, _)| used > u) {
                slot.window = Some((used, threshold));
            }
            if let Some(t) = limit.resets {
                slot.until = slot.until.max(Some(t.as_millisecond()));
            } else {
                unknown = true;
            }
        }
        if unknown {
            slot.until = None;
        }
        if slot.window.is_some() {
            let detail = if !capped {
                "credits"
            } else if no_credits && exhausted {
                CREDITS_AND_CAP
            } else {
                "usage cap"
            };
            slot.exclude(Skip::Capped, detail);
        } else if !self.unread.is_empty() {
            slot.exclude(Skip::Capped, "usage unread");
        }
    }
}

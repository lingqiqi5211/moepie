use super::{
    backoff::{MINUTE, exponential},
    timing::HOUR,
    *,
};
use std::collections::HashMap;

/// A run is forgotten after this long. 0.1.17 kept some until it restarted.
pub(super) const KEEP: Duration = Duration::from_secs(35 * 86400);
/// Any client can name a model nobody serves, so each map drops its oldest
/// quarter beyond this many keys.
const MOST: usize = 4096;

/// One owner per gateway. Keys are stable account or key IDs, some followed by
/// a model. Expired entries still carry the next backoff rung, so they stay
/// for `KEEP`. `sweep` runs hourly from `record`, `slow_start`, `success` and
/// `lift`, or at once when a map passes `MOST`.
#[derive(Default)]
pub struct RestTable {
    pub(super) entries: HashMap<String, Rest>,
    pub(super) failures: HashMap<String, (Timestamp, u32)>,
    slow: HashMap<String, (Timestamp, u32)>,
    overloads: HashMap<String, (Timestamp, u32)>,
    answered: HashMap<String, Timestamp>,
    lifted: HashMap<String, Timestamp>,
    probed: HashMap<String, Timestamp>,
    misses: HashMap<String, Timestamp>,
    swept: Option<Timestamp>,
    pub(super) dirty: bool,
}
/// Keep what `at` dates within `KEEP`, then the newest three quarters of `MOST`.
fn trim<V>(map: &mut HashMap<String, V>, now: Timestamp, at: impl Fn(&V) -> Timestamp) {
    map.retain(|_, v| now <= at(v).after(KEEP));
    if map.len() > MOST {
        let mut times: Vec<_> = map.values().map(&at).collect();
        let spare = times.len() - MOST / 4 * 3;
        let (older, first, _) = times.select_nth_unstable(spare);
        let first = *first;
        // Of those recorded at that very instant, any will do.
        let mut ties = older.iter().filter(|t| **t == first).count();
        map.retain(|_, v| {
            let drop = at(v) < first || at(v) == first && ties > 0;
            ties -= usize::from(drop && at(v) == first);
            !drop
        });
    }
}
pub(super) fn probe_at(now: Timestamp, until: Timestamp, step: usize) -> Option<Timestamp> {
    let at = now.after(MINUTE * [1, 2, 5, 10][step.min(3)]);
    (at.after(Duration::from_secs(30)) < until).then_some(at)
}
fn provider(key: &str) -> &str {
    key.split(['@', '#']).next().unwrap_or(key)
}
impl RestTable {
    /// Keys held in memory, across every map.
    pub fn size(&self) -> usize {
        self.entries.len()
            + self.failures.len()
            + self.slow.len()
            + self.overloads.len()
            + self.answered.len()
            + self.lifted.len()
            + self.probed.len()
            + self.misses.len()
    }
    fn sweep(&mut self, now: Timestamp) {
        let largest = [
            self.entries.len(),
            self.failures.len(),
            self.slow.len(),
            self.overloads.len(),
            self.answered.len(),
            self.lifted.len(),
        ]
        .into_iter()
        .max();
        if largest <= Some(MOST)
            && self
                .swept
                .is_some_and(|at| now < at.after(HOUR) && at <= now)
        {
            return;
        }
        self.swept = Some(now);
        let count = self.entries.len();
        // By its end, so a long rest outlives a flood of unknown models.
        trim(&mut self.entries, now, |r| r.until);
        self.dirty |= count != self.entries.len();
        trim(&mut self.failures, now, |v| v.0);
        trim(&mut self.slow, now, |v| v.0);
        trim(&mut self.overloads, now, |v| v.0);
        for map in [
            &mut self.answered,
            &mut self.lifted,
            &mut self.probed,
            &mut self.misses,
        ] {
            trim(map, now, |at| *at);
        }
    }
    pub fn get(&self, key: &str, now: Timestamp) -> Option<&Rest> {
        self.entries.get(key).filter(|r| now < r.until)
    }
    pub fn active(&self, t: Target<'_>, now: Timestamp) -> Option<&Rest> {
        self.get(t.key, now)
            .or_else(|| self.get(&t.model_key(), now))
    }
    pub fn held(&self, t: Target<'_>, now: Timestamp) -> Option<(u16, &str)> {
        let r = self.active(t, now)?;
        if r.message.is_empty() {
            return None;
        }
        match r.reason {
            Reason::Restricted => Some((if r.status < 400 { 403 } else { r.status }, &r.message)),
            Reason::Verify if now.after(MINUTE * 29) < r.until => Some((r.status, &r.message)),
            _ => None,
        }
    }
    pub(super) fn run(&self, key: &str, now: Timestamp, why: Reason) -> u32 {
        let runs = if why == Reason::Slow {
            &self.slow
        } else {
            &self.overloads
        };
        let Some((at, n)) = runs.get(key) else {
            return 1;
        };
        if now >= at.after(MINUTE * 30) {
            return 1;
        }
        if self.get(key, now).is_some_and(|p| p.reason == why) {
            *n
        } else {
            n.saturating_add(1)
        }
    }
    pub fn slow_start(
        &mut self,
        t: Target<'_>,
        now: Timestamp,
        options: &Options<'_>,
    ) -> Option<Rest> {
        if options.no_fail_rest {
            return None;
        }
        let key = t.model_key();
        let n = self.run(&key, now, Reason::Slow);
        self.slow.insert(key.clone(), (now, n));
        self.sweep(now);
        if n < 2 {
            return None;
        }
        let mut r = Rest::new(t, 504, Reason::Slow, now);
        r.scope_to(t);
        r.failures = n;
        if n > 2 {
            r.by = By::Backoff
        }
        r.until = now.after(exponential(n - 1, options.rest_cap, MINUTE * 10));
        self.record(r, now);
        self.entries.get(&key).cloned()
    }
    pub fn record(&mut self, r: Rest, now: Timestamp) {
        let key = &r.key;
        if r.reason == Reason::Overloaded {
            self.overloads.insert(key.clone(), (now, r.failures));
        }
        for (key, n) in &r.counted {
            self.failures.insert(key.clone(), (now, *n));
        }
        if r.probe_spent {
            self.probed.remove(key);
            self.misses.insert(key.clone(), now);
        }
        if let Some(p) = self.entries.get(key) {
            let named = p.ask_at.is_some()
                && p.reason == r.reason
                && matches!(r.by, By::RetryAfter | By::Resets);
            if p.until > r.until && !named {
                return;
            }
            self.dirty |= p.kept();
        }
        self.dirty |= r.kept();
        self.entries.insert(key.clone(), r);
        self.sweep(now);
    }
    pub fn needs_save(&self) -> bool {
        self.dirty
    }
    fn clear(&mut self, key: &str) -> bool {
        let Some(old) = self.entries.remove(key) else {
            return false;
        };
        self.dirty |= old.kept();
        true
    }
    pub fn lift(&mut self, key: &str, now: Timestamp) -> bool {
        self.lifted.insert(key.into(), now);
        self.sweep(now);
        self.clear(key)
    }
    pub fn lifted(&self) -> &HashMap<String, Timestamp> {
        &self.lifted
    }
    pub fn lift_all(&mut self, key: &str, now: Timestamp) -> usize {
        let prefix = format!("{key}/");
        let keys: Vec<_> = self
            .entries
            .keys()
            .filter(|k| k.starts_with(&prefix))
            .cloned()
            .collect();
        for k in &keys {
            self.lift(k, now);
        }
        keys.len() + usize::from(self.lift(key, now))
    }
    pub fn renewed(&mut self, agent: &str, user: &str, restarted: bool, now: Timestamp) {
        let keys: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, r)| {
                r.agent == agent
                    && r.user.eq_ignore_ascii_case(user)
                    && (r.reason == Reason::Quota
                        || r.by == By::Window
                        || r.reason == Reason::Credit && agent == "codex")
                    && restarted == matches!(r.by, By::Resets | By::RetryAfter)
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys {
            self.lift(&k, now);
        }
    }
    /// The caller has finished reading a previously unknown pooled allowance.
    pub fn narrow(&mut self, t: Target<'_>, until: Timestamp) {
        if t.model.is_empty()
            || !self
                .entries
                .get(t.key)
                .is_some_and(|r| r.reason == Reason::Quota && r.until == until)
        {
            return;
        }
        if let Some(mut r) = self.entries.remove(t.key) {
            r.scope_to(t);
            if self.entries.get(&r.key).is_none_or(|p| p.until < until) {
                self.clear(&r.key);
                self.entries.insert(r.key.clone(), r);
            }
        }
    }
    pub fn success(&mut self, t: Target<'_>, now: Timestamp) {
        self.answered.insert(provider(t.key).into(), now);
        for k in [t.key, &t.model_key()] {
            self.clear(k);
            self.failures.remove(k);
            self.misses.remove(k);
            self.probed.remove(k);
            self.slow.remove(k);
            self.overloads.remove(k);
        }
        self.sweep(now);
    }
    pub fn answered_lately(&self, key: &str, now: Timestamp) -> bool {
        self.answered
            .get(provider(key))
            .is_some_and(|t| now < t.after(MINUTE * 5))
    }
    pub fn forget_overload(&mut self, t: Target<'_>, now: Timestamp) {
        for key in [t.key, &t.model_key()] {
            if self.get(key, now).is_some_and(|r| r.by == By::Overloaded) {
                self.clear(key);
            }
        }
        self.overloads.remove(&t.model_key());
    }
    /// Undo only the counts for this attempt when a sibling gave the same refusal.
    pub fn undo(&mut self, r: &Rest) {
        for (k, _) in &r.counted {
            if let Some((_, n)) = self.failures.get_mut(k) {
                *n -= 1;
                if *n == 0 {
                    self.failures.remove(k);
                }
            }
        }
        if self
            .entries
            .get(&r.key)
            .is_some_and(|p| p.until == r.until && p.reason == r.reason)
        {
            self.clear(&r.key);
        }
    }
    pub(super) fn missed(&self, key: &str, now: Timestamp) -> bool {
        self.misses.contains_key(key)
            || self
                .probed
                .get(key)
                .is_some_and(|at| now < at.after(MINUTE * 30))
    }
    /// Claim due probes once. Pass the returned deadline back to `probed`.
    pub fn due(&mut self, now: Timestamp) -> Vec<(String, Timestamp)> {
        self.entries
            .values_mut()
            .filter_map(|r| {
                if now < r.until && r.probe? <= now {
                    r.probe = None;
                    r.probing = true;
                    Some((r.key.clone(), r.until))
                } else {
                    None
                }
            })
            .collect()
    }
    pub fn probed(&mut self, key: &str, until: Timestamp, success: bool, now: Timestamp) -> bool {
        let Some(r) = self.entries.get_mut(key) else {
            return false;
        };
        if r.until != until
            || now >= until
            || r.reason != Reason::Other
            || r.by != By::Backoff
            || !r.probing
        {
            return false;
        }
        r.probing = false;
        if !success {
            r.step = r.step.saturating_add(1);
            r.probe = probe_at(now, until, r.step);
            return false;
        }
        self.probed.insert(key.into(), now);
        self.lift(key, now)
    }
}

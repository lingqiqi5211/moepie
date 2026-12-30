use super::{
    backoff::{MINUTE, exponential},
    *,
};
use std::collections::{BTreeSet, HashMap};

/// A run is forgotten after this long. 0.1.17 kept some until it restarted.
pub(super) const KEEP: Duration = Duration::from_secs(35 * 86400);
const ANSWER_WINDOW: Duration = Duration::from_secs(5 * 60);
const PROBE_WINDOW: Duration = Duration::from_secs(30 * 60);

// The last instant of day 35 is still eligible.
fn history_expiry(at: Timestamp) -> Timestamp {
    at.after(KEEP).after(Duration::from_nanos(1))
}

pub(super) const MOST: usize = 4096;
const UNKNOWN: usize = 1024;
type Runs = HashMap<String, (Timestamp, u32)>;
type Expiry = BTreeSet<(Timestamp, String)>;

// A full map stops learning new keys until space is released. Existing runs
// still advance. Never replace a live count to admit another key.
fn remember<V>(map: &mut HashMap<String, V>, key: &str, value: V, limit: usize) {
    if map.len() < limit || map.contains_key(key) {
        map.insert(key.into(), value);
    }
}

impl Rest {
    fn current_window(&self) -> bool {
        self.window_scope
            .as_ref()
            .is_none_or(|scope| scope.strong_count() != 0)
    }
    // Earlier than this the entry can still affect routing or a later rung.
    fn expires(&self) -> Timestamp {
        match self.reason {
            Reason::Credit | Reason::Quota => history_expiry(self.until),
            Reason::Rate => self.until.after(MINUTE * 30),
            _ => self.until,
        }
    }
}

/// One owner per gateway. The two indexes each have one item per rest in
/// their pool. A flood of unknown models neither scans nor displaces other
/// rests. Failure counts have their own lifetime, even after a rest ends.
#[derive(Default, Clone)]
pub struct RestTable {
    pending: ProbeQueue,
    pub(super) entries: HashMap<String, Rest>,
    expiry: Expiry,
    unknown: Expiry,
    failures: Runs,
    unserved: Runs,
    slow: Runs,
    overloads: Runs,
    answered: HashMap<String, Timestamp>,
    lifted: HashMap<String, Timestamp>,
    probed: HashMap<String, Timestamp>,
    misses: HashMap<String, Timestamp>,
    sweep_at: Option<Timestamp>,
    pub(super) dirty: bool,
}
pub(super) fn probe_at(now: Timestamp, until: Timestamp, step: usize) -> Option<Timestamp> {
    let at = now.after(MINUTE * [1, 2, 5, 10][step.min(3)]);
    (at.after(Duration::from_secs(30)) < until).then_some(at)
}
fn provider(key: &str) -> &str {
    key.split(['@', '#']).next().unwrap_or(key)
}
/// Keep alongside the listener's RestTable under the same lock. `due` on
/// that table takes all eligible claims at once. Retain excess and cancelled
/// work here so neither consumes a backoff step. At most one pending claim
/// per current rest, pruned on the next dispatch or dropped with the table.
#[derive(Default, Clone)]
pub struct ProbeQueue(std::collections::VecDeque<(String, Timestamp)>);
impl ProbeQueue {
    pub fn take(
        &mut self,
        table: &mut RestTable,
        now: Timestamp,
        slots: usize,
    ) -> Vec<(String, Timestamp)> {
        self.0
            .retain(|(key, until)| table.awaiting_probe(key, *until, now));
        self.0.extend(table.due(now));
        self.0.drain(..slots.min(self.0.len())).collect()
    }
    pub fn cancel(&mut self, key: String, until: Timestamp) {
        let claim = (key, until);
        if !self.0.contains(&claim) {
            self.0.push_front(claim);
        }
    }
}

impl RestTable {
    pub fn claim_probes(&mut self, now: Timestamp, slots: usize) -> Vec<(String, Timestamp)> {
        let mut queue = std::mem::take(&mut self.pending);
        let jobs = queue.take(self, now, slots);
        self.pending = queue;
        jobs
    }
    pub fn cancel_probe(&mut self, key: String, until: Timestamp) {
        self.pending.cancel(key, until);
    }

    /// Keys held in memory, across every map.
    pub fn size(&self) -> usize {
        self.entries.len()
            + self.failures.len()
            + self.unserved.len()
            + self.slow.len()
            + self.overloads.len()
            + self.answered.len()
            + self.lifted.len()
            + self.probed.len()
            + self.misses.len()
    }
    fn sweep(&mut self, now: Timestamp) {
        for index in [&mut self.expiry, &mut self.unknown] {
            while let Some((at, key)) = index.first() {
                if *at > now {
                    break;
                }
                if let Some(r) = self.entries.remove(key) {
                    self.dirty |= r.kept();
                }
                index.pop_first();
            }
        }
        // The shortest new counter is a recent answer. Scan then or at the
        // earliest remaining expiry, including at capacity.
        let mut next = now.after(ANSWER_WINDOW);
        if self.sweep_at.is_some_and(|at| now < at && at <= next) {
            return;
        }
        let mut keep = |until: Timestamp| {
            if until <= now {
                return false;
            }
            next = next.min(until);
            true
        };
        for runs in [&mut self.failures, &mut self.unserved] {
            runs.retain(|_, (at, _)| keep(history_expiry(*at)));
        }
        for runs in [&mut self.slow, &mut self.overloads] {
            runs.retain(|_, (at, _)| keep(at.after(MINUTE * 30)));
        }
        self.answered.retain(|_, at| keep(at.after(ANSWER_WINDOW)));
        self.probed.retain(|_, at| keep(at.after(PROBE_WINDOW)));
        for map in [&mut self.lifted, &mut self.misses] {
            map.retain(|_, at| keep(history_expiry(*at)));
        }
        self.sweep_at = Some(next);
    }
    fn pool(&mut self, why: Reason) -> &mut Expiry {
        if why == Reason::Unserved {
            &mut self.unknown
        } else {
            &mut self.expiry
        }
    }
    pub(super) fn insert(&mut self, r: Rest) {
        self.pool(r.reason).insert((r.expires(), r.key.clone()));
        self.entries.insert(r.key.clone(), r);
    }
    pub(super) fn history(&self, key: &str, now: Timestamp) -> Option<&Rest> {
        self.entries
            .get(key)
            .filter(|r| now < r.expires() && r.current_window())
    }
    pub(super) fn failures(&self, key: &str, now: Timestamp) -> u32 {
        self.failures
            .get(key)
            .or_else(|| self.unserved.get(key))
            .filter(|(at, _)| now < history_expiry(*at))
            .map_or(0, |(_, n)| *n)
    }
    pub fn get(&self, key: &str, now: Timestamp) -> Option<&Rest> {
        self.entries
            .get(key)
            .filter(|r| now < r.until && r.current_window())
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
        self.sweep(now);
        remember(&mut self.slow, &key, (now, n), MOST);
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
        self.record(r.clone(), now);
        Some(r)
    }
    pub fn record(&mut self, r: Rest, now: Timestamp) {
        // A reply for the previous project may arrive after the new one.
        if !r.current_window() {
            return;
        }
        self.sweep(now);
        let key = &r.key;
        let limit = if r.reason == Reason::Unserved {
            UNKNOWN
        } else {
            MOST
        };
        if self.pool(r.reason).len() >= limit
            && !self.entries.get(key).is_some_and(|old| {
                (old.reason == Reason::Unserved) == (r.reason == Reason::Unserved)
            })
        {
            return;
        }
        if r.reason == Reason::Overloaded {
            remember(&mut self.overloads, key, (now, r.failures), MOST);
        }
        for (key, n) in &r.counted {
            if r.reason == Reason::Unserved && !self.failures.contains_key(key)
                || self.unserved.contains_key(key)
            {
                remember(&mut self.unserved, key, (now, *n), UNKNOWN);
            } else {
                remember(&mut self.failures, key, (now, *n), MOST);
            }
        }
        if r.probe_spent {
            self.probed.remove(key);
            remember(&mut self.misses, key, now, MOST);
        }
        if let Some(p) = self.entries.get(key) {
            let named = p.ask_at.is_some()
                && p.reason == r.reason
                && matches!(r.by, By::RetryAfter | By::Resets);
            if p.current_window() && p.until > r.until && !named {
                return;
            }
            self.clear(key);
        }
        self.dirty |= r.kept();
        self.insert(r);
    }
    pub fn needs_save(&self) -> bool {
        self.dirty
    }
    fn clear(&mut self, key: &str) -> bool {
        let Some(old) = self.entries.remove(key) else {
            return false;
        };
        self.pool(old.reason)
            .remove(&(old.expires(), old.key.clone()));
        self.dirty |= old.kept();
        true
    }
    pub fn lift(&mut self, key: &str, now: Timestamp) -> bool {
        self.sweep(now);
        remember(&mut self.lifted, key, now, MOST);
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
            self.expiry.remove(&(r.expires(), r.key.clone()));
            r.scope_to(t);
            if self.entries.get(&r.key).is_none_or(|p| p.until < until) {
                self.clear(&r.key);
                self.insert(r);
            }
        }
    }
    pub fn lift_quota(&mut self, t: Target<'_>, now: Timestamp) {
        for key in [t.key, &t.model_key()] {
            if self
                .get(key, now)
                .is_some_and(|r| matches!(r.reason, Reason::Quota | Reason::Credit))
            {
                self.lift(key, now);
            }
        }
    }
    pub fn success(&mut self, t: Target<'_>, now: Timestamp) {
        self.sweep(now);
        remember(&mut self.answered, provider(t.key), now, MOST);
        for k in [t.key, &t.model_key()] {
            self.clear(k);
            self.failures.remove(k);
            self.unserved.remove(k);
            self.misses.remove(k);
            self.probed.remove(k);
            self.slow.remove(k);
            self.overloads.remove(k);
        }
    }
    pub fn answered_lately(&self, key: &str, now: Timestamp) -> bool {
        self.answered
            .get(provider(key))
            .is_some_and(|t| now < t.after(ANSWER_WINDOW))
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
            for runs in [&mut self.failures, &mut self.unserved] {
                if let Some((_, n)) = runs.get_mut(k) {
                    *n -= 1;
                    if *n == 0 {
                        runs.remove(k);
                    }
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
        self.misses
            .get(key)
            .is_some_and(|at| now < history_expiry(*at))
            || self
                .probed
                .get(key)
                .is_some_and(|at| now < at.after(PROBE_WINDOW))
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
    /// Both dispatch and completion must still refer to the claimed outage.
    pub fn awaiting_probe(&self, key: &str, until: Timestamp, now: Timestamp) -> bool {
        self.get(key, now).is_some_and(|r| {
            r.until == until
                && r.reason == Reason::Other
                && r.by == By::Backoff
                && r.probing
                && r.probe.is_none()
        })
    }
    pub fn probed(&mut self, key: &str, until: Timestamp, success: bool, now: Timestamp) -> bool {
        if !self.awaiting_probe(key, until, now) {
            return false;
        }
        let r = self.entries.get_mut(key).expect("checked probe claim");
        r.probing = false;
        if !success {
            r.step = r.step.saturating_add(1);
            r.probe = probe_at(now, until, r.step);
            return false;
        }
        let lifted = self.lift(key, now);
        remember(&mut self.probed, key, now, MOST);
        lifted
    }
}

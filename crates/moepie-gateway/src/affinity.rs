//! Gateway-owned state across catalog generations. Times are Unix milliseconds.
pub(crate) mod policy;
mod seals;
pub use seals::SealKind;
mod store;

#[cfg(test)]
#[path = "../../../tests/unit-rust/src/private/affinity.rs"]
mod tests;

use crate::{
    plan::{Candidate, Credential},
    session::{SessionKey, Turn, host},
};
use moepie_core::routes::{
    self, Timestamp,
    groups::{Group, RuleRequest},
};
use moepie_protocol::ir::Usage;
pub use policy::{Decision, Policy, Strict, stands_in};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, MutexGuard},
};

const HOUR: i64 = 3_600_000;
const KEEP: i64 = 30 * 24 * HOUR;
const WORTH: u64 = 1024;
const LIMIT: usize = 4096;
const DEFAULT_COLD: i64 = 300_000;

pub fn cold_after(c: &Candidate) -> i64 {
    if matches!(&c.credential,Credential::Account{agent,..} if agent=="codex")
        || moepie_protocol::quirks::Rules::new(&host(c).unwrap_or_default(), "", "")
            .is_deepseek_api()
    {
        HOUR
    } else {
        DEFAULT_COLD
    }
}

fn recent(now: i64, at: i64, limit: i64) -> bool {
    now.saturating_sub(at) <= limit
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
struct HourCache {
    tokens: u64,
    at: i64,
}
impl HourCache {
    fn update(&mut self, u: &Usage, now: i64) {
        let read = u.cache_read.unwrap_or_default();
        let write = u.cache_write_1h.unwrap_or_default();
        if write > 0 {
            self.tokens = read.saturating_add(write);
        } else if read < self.tokens || !recent(now, self.at, HOUR) {
            self.tokens = 0;
        }
        self.at = now;
    }
    fn warm(&self, now: i64) -> bool {
        self.tokens >= WORTH && recent(now, self.at, HOUR)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Answer {
    pub key: String,
    pub model: String,
    pub effort: String,
    pub turn: usize,
    pub at: i64,
    pub read: u64,
    pub written: u64,
    pub stood_in: bool,
    hour: HourCache,
}
impl Answer {
    fn new(c: &Candidate, turn: usize, now: i64) -> Self {
        Self {
            key: c.row.key.clone(),
            model: c.row.member.model.clone(),
            effort: c.row.member.effort.clone(),
            turn,
            at: now,
            read: 0,
            written: 0,
            stood_in: false,
            hour: HourCache::default(),
        }
    }
    fn warm(&self, c: &Candidate, now: i64) -> bool {
        self.read.saturating_add(self.written) >= WORTH
            && (recent(now, self.at, cold_after(c)) || self.hour.warm(now))
    }
}

// Ordered by write, not by time. After a clock rollback the entries written
// since would otherwise look the oldest and push each other out.
struct Recent<T, K = SessionKey> {
    entries: HashMap<K, ((i64, u64), T)>,
    order: BTreeMap<u64, K>,
    sequence: u64,
}
impl<T, K> Default for Recent<T, K> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            order: BTreeMap::new(),
            sequence: 0,
        }
    }
}
impl<T, K: Copy + Eq + std::hash::Hash> Recent<T, K> {
    fn get(&self, key: K, now: i64) -> Option<&T> {
        let ((at, _), item) = self.entries.get(&key)?;
        recent(now, *at, KEEP).then_some(item)
    }
    fn remove(&mut self, key: K) -> Option<i64> {
        let ((at, rank), _) = self.entries.remove(&key)?;
        self.order.remove(&rank);
        Some(at)
    }
    fn put(&mut self, key: K, at: i64, item: T) {
        self.put_with(key, at, item, |_, _| {});
    }
    fn put_with(&mut self, key: K, at: i64, item: T, mut removed: impl FnMut(K, i64)) {
        if let Some(old) = self.remove(key) {
            removed(key, old);
        }
        while let Some((_, &first)) = self.order.first_key_value() {
            if self.order.len() < LIMIT && self.get(first, at).is_some() {
                break;
            }
            let old = self.remove(first).expect("ordered entry");
            removed(first, old);
        }
        self.sequence = self.sequence.wrapping_add(1);
        self.order.insert(self.sequence, key);
        self.entries.insert(key, ((at, self.sequence), item));
    }
}

#[derive(Default)]
struct Table {
    answers: Recent<Answer>,
    leads: policy::Leads,
    opening: Recent<Answer>,
    rules: Recent<RuleState>,
    refused: seals::Refusals,
    revision: u64,
}

impl Table {
    fn answer(&mut self, key: SessionKey, answer: Answer) {
        let at = answer.at;
        self.answers
            .put_with(key, at, answer, |k, time| self.leads.remove(k, time));
        self.leads.insert(key, at);
    }
}

/// Completion facts for one successfully delivered answer.
pub struct Completion<'a> {
    pub turn: usize,
    pub usage: &'a Usage,
    pub stood_in: bool,
    pub now: i64,
}

/// Each table is keyed by the caller, scope, conversation and optional agent
/// digests. Each retains at most 4096 entries. Writes evict expired and then
/// oldest entries. Answers and rule decisions expire after 30 days, opening
/// reservations are released on completion and ignored after 30 minutes.
#[derive(Clone, Default)]
pub struct Affinity {
    table: Arc<Mutex<Table>>,
    writer: Option<store::Writer>,
}

impl Affinity {
    fn lock(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn changed(&self, t: &mut Table) {
        t.revision = t.revision.wrapping_add(1);
        if let Some(w) = &self.writer {
            w.notify();
        }
    }
    pub fn get(&self, key: SessionKey, now: i64) -> Option<Answer> {
        self.lock().answers.get(key, now).cloned()
    }

    pub(crate) fn lead_answer(&self, mut key: SessionKey, now: i64) -> Option<Answer> {
        let table = self.lock();
        table
            .answers
            .get(key, now)
            .or_else(|| {
                // Ruled openings partition the scope by words. Search their index
                // only within this gateway key and routing group.
                key.lead_scope = Some(key.scope);
                table.answers.get(table.leads.latest(key)?, now)
            })
            .cloned()
    }

    pub fn remember(&self, key: SessionKey, candidate: &Candidate, completion: Completion<'_>) {
        let Completion {
            turn,
            usage,
            stood_in,
            now,
        } = completion;
        let mut answer = Answer::new(candidate, turn, now);
        answer.read = usage.cache_read.unwrap_or_default();
        answer.written = usage.cache_write.unwrap_or_default();
        if answer.read == 0 && answer.written == 0 {
            answer.written = usage.input.unwrap_or_default();
        }
        answer.stood_in = stood_in;
        let mut t = self.lock();
        if let Some(last) = t.answers.get(key, now)
            && last.key == answer.key
            && last.model == answer.model
        {
            answer.stood_in |= last.stood_in;
            answer.hour = last.hour.clone();
        }
        answer.hour.update(usage, now);
        t.opening.remove(key);
        t.answer(key, answer);
        self.changed(&mut t);
    }

    /// Active first-turn reservations, excluding already remembered sessions.
    pub fn opening_count(&self) -> usize {
        self.lock().opening.entries.len()
    }
    /// Release the opening reservation even when no candidate answered.
    pub fn opened(&self, key: SessionKey) {
        self.lock().opening.remove(key);
    }

    pub fn forget(&self, key: SessionKey, candidate: &Candidate) {
        let mut t = self.lock();
        t.opening.remove(key);
        if let Some((_, last)) = t.answers.entries.get(&key)
            && last.same_vendor(candidate)
        {
            let at = t.answers.remove(key).expect("matched answer");
            t.leads.remove(key, at);
            self.changed(&mut t);
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct RuleState {
    turn: usize,
    number: usize,
    target: String,
    intent: String,
    effort: String,
    wanted: String,
    at: i64,
    input: i64,
    size: i64,
    answered: Option<i64>,
    hour: HourCache,
    cold: i64,
}

#[derive(Default)]
pub struct RuleDecision {
    pub hit: routes::RuleHit,
    pub effort: String,
    pub wanted: String,
    pub compact: bool,
    pub(crate) pending: Option<RuleState>,
}

impl RuleState {
    fn keep_effort(&self, pick: &str, tokens: i64, now: i64) -> bool {
        let rank = |s: &str| {
            [
                "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
            ]
            .iter()
            .position(|v| *v == s)
        };
        let last = self.answered.unwrap_or(self.at).max(self.at);
        let cold = if self.cold > 0 {
            self.cold
        } else {
            DEFAULT_COLD
        };
        !pick.is_empty()
            && !self.effort.is_empty()
            && pick != self.effort
            && rank(pick) <= rank(&self.effort)
            && tokens >= self.size / 2
            && (recent(now, last, cold) || self.hour.warm(now))
    }
}

/// Classify outside the table lock. Pass the group's optional automatic effort
/// in `pick` and the classifier result in `query.intent`. `now` replaces
/// `query.at`. `query.thinking` is false when the client turned reasoning off,
/// even if `query.effort` has a level.
pub struct RuleInput<'a> {
    pub now: Timestamp,
    pub group: &'a Group,
    pub query: &'a RuleRequest,
    pub contexts: &'a HashMap<String, i64>,
    pub pick: &'a str,
}
impl Affinity {
    pub fn previous_rule(&self, key: SessionKey, now: i64) -> Option<(String, String, i64)> {
        self.lock()
            .rules
            .get(key, now)
            .map(|r| (r.intent.clone(), r.effort.clone(), r.input))
    }
    pub fn rule(&self, key: SessionKey, turn: Turn, input: RuleInput<'_>) -> RuleDecision {
        self.decide_rule(key, turn, input, routes::Mode::Advance)
    }

    pub(crate) fn decide_rule(
        &self,
        key: SessionKey,
        turn: Turn,
        input: RuleInput<'_>,
        mode: routes::Mode,
    ) -> RuleDecision {
        let RuleInput {
            now,
            group,
            query,
            contexts,
            pick,
        } = input;
        let query = &RuleRequest {
            at: Some(now),
            ..query.clone()
        };
        let now = now.as_millisecond();
        let mut t = self.lock();
        let old = t.rules.get(key, now).cloned();
        let mut state = old.clone().unwrap_or_default();
        let compact = query.compact && group.live().iter().any(|r| r.compact);
        let phase = if !turn.within {
            routes::Turn::Start
        } else if old.is_some() && (turn.number == 0 || state.turn == turn.number) {
            routes::Turn::Held {
                number: state.number,
                target: &state.target,
                intent: &state.intent,
            }
        } else {
            routes::Turn::Unseen
        };
        let hit = routes::decide_rule(group, query, phase, state.input, contexts);
        if compact || !group.ruled() || group.routing == "manual" {
            return RuleDecision {
                hit,
                compact,
                pending: None,
                effort: String::new(),
                wanted: String::new(),
            };
        }
        if !turn.within {
            state.intent = query.intent.clone();
            let pick = if query.thinking { pick } else { "" };
            if state.keep_effort(pick, query.tokens, now) {
                state.wanted = pick.into();
            } else {
                state.effort = pick.into();
                state.wanted.clear();
            }
        }
        if !turn.within || hit.grown {
            state.turn = turn.number;
            state.number = hit.number;
            state.target = hit.targets.first().cloned().unwrap_or_default();
        }
        let mut pending = None;
        if !turn.within || hit.grown || old.is_some() {
            state.at = now;
            state.size = query.tokens;
            if mode == routes::Mode::Advance {
                t.rules.put(key, now, state.clone());
                self.changed(&mut t);
            } else {
                pending = Some(state.clone());
            }
        }
        if !query.thinking || hit.waits {
            state.effort.clear();
            state.wanted.clear();
        }
        RuleDecision {
            hit,
            compact,
            effort: state.effort,
            wanted: state.wanted,
            pending,
        }
    }

    /// Only a complete advancing plan publishes the decisions it actually used.
    pub(crate) fn commit(
        &self,
        key: SessionKey,
        decision: &mut Decision,
        rules: &mut [crate::plan::AppliedRule],
    ) {
        let mut t = self.lock();
        if let Some(answer) = decision.opening.take() {
            t.opening.put(key, answer.at, answer);
        }
        for rule in rules {
            if let (Some(key), Some(mut state)) = (rule.key, rule.decision.pending.take()) {
                // A previous request can finish after the preview. Only
                // rule_answered owns these fields, including cache expiry.
                if let Some(current) = t.rules.get(key, state.at) {
                    state.input = current.input;
                    state.answered = current.answered;
                    state.cold = current.cold;
                    state.hour = current.hour.clone();
                }
                t.rules.put(key, state.at, state);
                self.changed(&mut t);
            }
        }
    }
    pub fn rule_answered(&self, key: SessionKey, c: &Candidate, u: &Usage, now: i64) {
        // Unlike the Go counters, IR input already includes cached tokens.
        let tokens = u.input.unwrap_or_default().max(
            u.cache_read
                .unwrap_or_default()
                .saturating_add(u.cache_write.unwrap_or_default()),
        );
        if tokens == 0 {
            return;
        }
        let cold = cold_after(c);
        let mut t = self.lock();
        if let Some((_, state)) = t.rules.entries.get_mut(&key)
            && recent(now, state.at, KEEP)
        {
            state.input = tokens.min(i64::MAX as u64) as i64;
            state.answered = Some(now);
            state.cold = cold;
            state.hour.update(u, now);
            self.changed(&mut t);
        }
    }
}

use super::{Affinity, Answer, Table, WORTH, recent};
use crate::{
    plan::Candidate,
    session::{SessionKey, Turn},
};
use moepie_core::routes::{Mode, Plan, Scheduler, Strategy};
use std::collections::{BTreeSet, HashMap};

type Digest = [u8; 32];

// One entry per ruled, non-agent answer. Rebuilt on load, removed with the
// answer on replacement, eviction or forget, so it shares the 4096 limit.
#[derive(Default)]
pub(super) struct Leads(BTreeSet<(Digest, Digest, i64, Digest)>);

impl Leads {
    pub(super) fn insert(&mut self, key: SessionKey, at: i64) {
        if let Some(scope) = key.lead_scope
            && key.lead.is_none()
        {
            self.0.insert((scope, key.conversation, at, key.scope));
        }
    }
    pub(super) fn remove(&mut self, key: SessionKey, at: i64) {
        if let Some(scope) = key.lead_scope {
            self.0.remove(&(scope, key.conversation, at, key.scope));
        }
    }
    pub(super) fn latest(&self, mut key: SessionKey) -> Option<SessionKey> {
        let scope = key.lead_scope?;
        let first = (scope, key.conversation, i64::MIN, [0; 32]);
        let last = (scope, key.conversation, i64::MAX, [255; 32]);
        key.scope = self.0.range(first..=last).next_back()?.3;
        Some(key)
    }
}

const HELD_FOR: i64 = 1_800_000;
#[derive(Default)]
pub struct Policy<'a> {
    pub turn: Turn,
    /// Empty uses cache affinity. Other values are off, session, turn and strict.
    pub mode: &'a str,
    pub routing: &'a str,
    pub group: bool,
    /// Do not rebalance nested groups or providers with independent routing.
    pub independent: bool,
}

#[derive(Debug, Default)]
pub struct Decision {
    pub why: &'static str,
    /// Index in the original plan, before reordering.
    pub kept: Option<usize>,
    pub main: Option<usize>,
    pub promote: Option<usize>,
    rotate: bool,
    pub(super) opening: Option<Answer>,
}

/// Before ordering, restore a usage-capped owner or surface its non-bypassable hold.
/// Only pass previously authorized rows here.
#[derive(Debug, PartialEq, Eq)]
pub enum Strict {
    Ordinary,
    Restore(Vec<usize>),
    Held(usize),
}

pub(super) fn upstream<'a>(c: &Candidate, model: &'a str) -> &'a str {
    if !c.provider.is_remote() {
        ""
    } else if model.starts_with("group/") {
        model
    } else {
        model.split_once('/').map_or("", |v| v.0)
    }
}
pub(crate) fn same_vendor(c: &Candidate, key: &str, model: &str) -> bool {
    key == c.row.key && (model.is_empty() || upstream(c, model) == upstream(c, &c.row.member.model))
}

impl Answer {
    pub fn same_vendor(&self, c: &Candidate) -> bool {
        same_vendor(c, &self.key, &self.model)
    }
    fn exact(&self, c: &Candidate) -> bool {
        self.key == c.row.key
            && self.model == c.row.member.model
            && self.effort == c.row.member.effort
    }
    fn position(&self, cs: &[Candidate]) -> Option<usize> {
        cs.iter()
            .position(|c| self.exact(c))
            .or_else(|| {
                cs.iter()
                    .position(|c| self.key == c.row.key && self.model == c.row.member.model)
            })
            .or_else(|| cs.iter().position(|c| self.same_vendor(c)))
    }
    pub fn strict(&self, live: &[Candidate], capped: &[Candidate], held: &[Candidate]) -> Strict {
        if live.iter().any(|c| self.same_vendor(c)) {
            return Strict::Ordinary;
        }
        let restore: Vec<_> = capped
            .iter()
            .enumerate()
            .filter_map(|(i, c)| self.same_vendor(c).then_some(i))
            .collect();
        if !restore.is_empty() {
            return Strict::Restore(restore);
        }
        held.iter()
            .position(|c| self.same_vendor(c))
            .map_or(Strict::Ordinary, Strict::Held)
    }
}

impl Decision {
    /// Call on the same expanded rows that were passed to decide. Apply rules
    /// to the resulting order. A strict choice may still have several models.
    pub fn apply(&self, scheduler: &mut Scheduler, cs: &mut Vec<Candidate>) {
        let Some(at) = self.kept.or(self.promote).filter(|&i| i < cs.len()) else {
            return;
        };
        if self.kept.is_some() {
            let plan = Plan {
                rows: cs.iter().map(|c| c.row.clone()).collect(),
                ..Default::default()
            };
            scheduler.kept(&plan, at);
        }
        cs[..=at].rotate_right(1);
        if self.why == "strict" {
            let owner = Answer::new(&cs[0], 0, 0);
            cs.retain(|c| owner.same_vendor(c));
        }
        if self.kept.is_some() || self.rotate {
            for (i, c) in cs.iter_mut().enumerate() {
                c.row.turn = self.rotate && i == 0;
            }
        }
    }
    fn reserve(&mut self, table: &mut Table, key: SessionKey, answer: Answer, mode: Mode) {
        if mode == Mode::Advance {
            table.opening.put(key, answer.at, answer);
        } else {
            self.opening = Some(answer);
        }
    }

    /// A compact-only request and a strict binding survive a broken stream.
    pub fn interrupted(&self, state: &Affinity, key: SessionKey, c: &Candidate, compact: bool) {
        if !compact && self.why != "strict" {
            state.forget(key, c);
        } else {
            state.opened(key);
        }
    }
}

fn spent(c: &Candidate) -> bool {
    // A group can order the row its own way. How far an account may be used
    // stays the provider's choice, and an unknown strategy keeps the reserve.
    let own: String = (c.provider.routing.get("routing"))
        .and_then(|v| serde_json::from_str(v.get()).ok())
        .unwrap_or_default();
    let strategy = Strategy::builtin(&own).unwrap_or(Strategy::Smart);
    c.row.seat.known && c.row.seat.used >= strategy.spent_share()
}
pub fn stands_in(c: &Candidate, planned: &[Candidate]) -> bool {
    c.place > 1
        && planned
            .iter()
            .any(|p| p.place > 0 && p.place < c.place && (p.row.rest.is_some() || spent(p)))
}
fn other_member(a: &Candidate, b: &Candidate) -> bool {
    let a = &a.row.member;
    let b = &b.row.member;
    match (a.via.first(), b.via.first()) {
        (Some(x), Some(y)) => x.id != y.id,
        (None, None) => a.provider != b.provider || a.model != b.model || a.effort != b.effort,
        _ => true,
    }
}
fn ready(first: &Candidate, c: &Candidate, spread: bool) -> bool {
    c.row.rest.is_none()
        && !c.row.aside
        && (!c.fallback || first.fallback)
        && (!c.row.credits_last || first.row.credits_last)
        && (!c.row.busy || first.row.busy)
        && !(spread && c.row.seat.known && c.row.seat.used >= 90.)
}

impl Affinity {
    pub fn decide(
        &self,
        key: SessionKey,
        policy: Policy<'_>,
        cs: &[Candidate],
        (now, mode): (i64, Mode),
    ) -> Decision {
        let turn = policy.turn;
        let mut decision = Decision {
            why: "first",
            ..Default::default()
        };
        if policy.mode == "off" {
            decision.why = "off";
            return decision;
        }
        let mut table = self.lock();
        let rotate = policy.routing == "rotate";
        let Some(last) = table.answers.get(key, now).cloned() else {
            let spread = matches!(policy.mode, "session" | "strict")
                && matches!(policy.routing, "" | "usage" | "pace");
            if cs.len() > 1
                && (rotate || spread)
                && (!policy.independent || (!rotate && key.lead.is_some()))
            {
                decision.promote = opening(&table, key, cs, now, !rotate);
                if !(spread && key.lead.is_some()) {
                    let answer = Answer::new(&cs[decision.promote.unwrap_or(0)], 0, now);
                    decision.reserve(&mut table, key, answer, mode);
                }
                decision.rotate = rotate;
            }
            return decision;
        };
        drop(table);
        let Some(at) = last.position(cs) else {
            decision.why = "gone";
            return decision;
        };
        let (first, c) = (&cs[0], &cs[at]);
        let start = at > 0 && !turn.within;
        let back = start && first.row.rest.is_none();
        let main = back && c.fallback && !first.fallback;
        let ordered = policy.routing == "order";
        let automatic = back && !first.row.aside && policy.mode.is_empty();
        decision.why = match policy.mode {
            "strict" => {
                decision.main = main.then_some(0);
                "strict"
            }
            _ if c.row.reserve > 0 => "reserve",
            _ if c.row.rest.is_some() => "resting",
            _ if at > 0 && c.row.credits_last && !first.row.credits_last => "credits",
            _ if start && c.row.busy && !first.row.busy => "busy",
            _ if main => "main",
            _ if automatic
                && ordered
                && if policy.group {
                    other_member(first, c)
                } else {
                    !first.fallback
                        && !c.fallback
                        && first.row.key != c.row.key
                        && last.warm(c, now)
                } =>
            {
                "order"
            }
            _ if automatic
                && !ordered
                && !rotate
                && last.stood_in
                && first.place > 0
                && first.place < c.place =>
            {
                "back"
            }
            _ if at > 0 && spent(c) => "spent",
            "session" => "session",
            _ if turn.within => "turn",
            _ if policy.mode == "turn" || rotate => "new-turn",
            _ if last.read.saturating_add(last.written) < WORTH => "no-cache",
            _ if !last.warm(c, now) => "cold",
            _ => "cache",
        };
        match decision.why {
            "session" | "strict" | "turn" | "cache" => decision.kept = Some(at),
            "new-turn" if rotate => {
                decision.rotate = true;
                decision.promote = (1..cs.len())
                    .map(|d| (at + d) % cs.len())
                    .find(|&i| ready(first, &cs[i], false));
            }
            _ => {}
        }
        decision
    }
}

fn opening(t: &Table, key: SessionKey, cs: &[Candidate], now: i64, spread: bool) -> Option<usize> {
    if spread && let Some(conversation) = key.lead {
        let parent = SessionKey {
            conversation,
            lead: None,
            ..key
        };
        let lookup = |k| {
            t.answers
                .get(k, now)
                .filter(|a| recent(now, a.at, HELD_FOR))
        };
        // Keep the old exact opening when available. Different opening
        // words share a parent only in a ruled group.
        let lead = lookup(parent).or_else(|| lookup(t.leads.latest(parent)?))?;
        return (1..cs.len()).find(|&i| lead.exact(&cs[i]) && ready(&cs[0], &cs[i], true));
    }
    let mut held = HashMap::new();
    for (k, (_, answer)) in t.answers.entries.iter().chain(&t.opening.entries) {
        if k.lead_scope.unwrap_or(k.scope) == key.lead_scope.unwrap_or(key.scope)
            && recent(now, answer.at, HELD_FOR)
            && !(spread && k.lead.is_some())
        {
            *held
                .entry((&answer.key, &answer.model, &answer.effort))
                .or_insert(0usize) += 1;
        }
    }
    let best = if held.is_empty() {
        0
    } else {
        cs.iter()
            .enumerate()
            .filter(|(i, c)| ready(&cs[0], c, spread && *i > 0))
            .min_by_key(|(_, c)| {
                held.get(&(&c.row.key, &c.row.member.model, &c.row.member.effort))
                    .copied()
                    .unwrap_or_default()
            })
            .map_or(0, |(i, _)| i)
    };
    (best > 0).then_some(best)
}

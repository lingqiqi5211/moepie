use super::{
    Plan,
    groups::{Group, Member, RuleRequest},
};
use std::collections::HashMap;

/// The gateway identifies a turn and supplies its prior decision, if any.
#[derive(Debug, Clone, Copy, Default)]
pub enum Turn<'a> {
    #[default]
    Start,
    Unseen,
    Held {
        number: usize,
        target: &'a str,
        intent: &'a str,
    },
}

#[derive(Debug, Default, Clone)]
pub struct RuleHit {
    /// One-based rule number. Zero means no match.
    pub number: usize,
    pub targets: Vec<String>,
    pub then: Vec<String>,
    pub use_effort: String,
    pub held: bool,
    pub waits: bool,
    pub grown: bool,
    pub small: Vec<String>,
    pub unready: bool,
    pub instead: String,
}

pub fn decide_rule(
    group: &Group,
    query: &RuleRequest,
    turn: Turn<'_>,
    previous_input: i64,
    contexts: &HashMap<String, i64>,
) -> RuleHit {
    let mut hit = RuleHit::default();
    let rules = group.live();
    if !group.ruled() || group.routing == "manual" {
        return hit;
    }
    let mut q = query.clone();
    q.tokens = q.tokens.max(previous_input);
    if q.compact && rules.iter().any(|r| r.compact) {
        for (i, r) in rules.iter().enumerate().filter(|(_, r)| r.matches(&q)) {
            for id in r.uses() {
                if contexts.get(&id).is_some_and(|&c| c > 0 && c < q.tokens) {
                    hit.small.push(id);
                } else {
                    hit.targets.push(id);
                }
            }
            if !hit.targets.is_empty() {
                hit.number = i + 1;
                break;
            }
        }
    } else if matches!(turn, Turn::Start) {
        if let Some(i) = group.match_rule(&q) {
            hit.number = i + 1;
            hit.targets = rules[i].uses();
        }
    } else {
        if let Turn::Held {
            number,
            target,
            intent,
        } = turn
        {
            q.intent = intent.into();
            if target.is_empty() {
                hit.held = true;
            } else if let Some(r) = number.checked_sub(1).and_then(|i| rules.get(i))
                && r.target == target
            {
                hit.held = true;
                hit.number = number;
                hit.targets = r.uses();
            } else {
                hit.waits = true;
            }
        } else {
            hit.waits = true;
        }
        // A previously unseen turn can still outgrow the smallest window.
        let limit = match hit.targets.first() {
            Some(id) => contexts.get(id).copied(),
            None => contexts.values().copied().filter(|&c| c > 0).min(),
        };
        if let Some(limit) = limit
            && limit > 0
            && i128::from(q.tokens) >= i128::from(limit) * 95 / 100
            && let Some(i) = group.match_rule(&q)
            && hit.targets.first() != Some(&rules[i].target)
            && contexts.get(&rules[i].target).is_some_and(|&c| c > limit)
        {
            hit = RuleHit {
                number: i + 1,
                targets: rules[i].uses(),
                grown: true,
                ..Default::default()
            };
        }
    }
    if hit.number > 0 {
        hit.use_effort.clone_from(&rules[hit.number - 1].use_effort);
        hit.then = group.then_uses(&q, hit.number, &hit.targets);
    }
    hit
}

fn same(a: &Member, b: &Member) -> bool {
    a.provider == b.provider && a.model == b.model && a.effort == b.effort && a.levels == b.levels
}

struct Named<'a> {
    member: &'a Member,
    target: usize,
    rank: usize,
}
fn named<'a>(members: &'a [Member], hit: &RuleHit) -> Vec<Named<'a>> {
    let mut out: Vec<Named<'_>> = vec![];
    for (target, id) in hit.targets.iter().chain(&hit.then).enumerate() {
        let mut found: Vec<_> = members.iter().filter_map(|m| m.member_in(id)).collect();
        found.sort_by_key(|m| m.at);
        let mut first = HashMap::new();
        for m in found {
            let own = target < hit.targets.len();
            if own && out.iter().any(|n| n.member.at == m.at) {
                continue;
            }
            // Preserve the chosen order inside a named group. Alternate
            // paths with a different home use their own listed positions.
            let home = own
                && hit.targets.contains(&m.id)
                && members.iter().any(|x| x.at == m.at && x.id == m.id);
            let rank = if home && m.path.len() > 1 {
                *first.entry(&m.id).or_insert(out.len())
            } else {
                out.len()
            };
            out.push(Named {
                member: m,
                target,
                rank,
            });
        }
    }
    out
}

impl Plan {
    /// Apply after any affinity choice. Repeat on the leading nested group
    /// with its relative members and its own rule hit.
    pub fn apply_rule(&mut self, members: &[Member], hit: &mut RuleHit, kept: bool) {
        if hit.targets.is_empty() {
            return;
        }
        let ordered = named(members, hit);
        let matching = |r: &super::PlanRow| ordered.iter().find(|n| same(n.member, &r.member));
        let place = |r: &super::PlanRow| matching(r).map(|n| n.target);
        let best = self
            .rows
            .iter()
            .filter(|r| r.rest.is_none())
            .filter_map(place)
            .min();
        let hold = hit.held
            && kept
            && self.rows.len() > 1
            && (best.is_none() || place(&self.rows[0]) == best);
        self.rows[usize::from(hold)..].sort_by_key(|r| {
            if r.rest.is_some() {
                usize::MAX
            } else {
                matching(r).map_or(usize::MAX, |n| n.rank)
            }
        });
        let lead = self
            .rows
            .first()
            .filter(|r| hold || r.rest.is_none())
            .and_then(place);
        hit.unready = lead.is_none_or(|p| p >= hit.targets.len());
        hit.instead = lead
            .filter(|&p| p > 0)
            .and_then(|p| hit.targets.iter().chain(&hit.then).nth(p))
            .cloned()
            .unwrap_or_default();
        for row in &mut self.rows {
            if let Some(n) = matching(row)
                && n.target < hit.targets.len()
            {
                // Relative members supplied for a nested rule have already
                // shed their prefix. A shared alternative may be deeper.
                let depth = members
                    .iter()
                    .find(|m| same(m, &row.member))
                    .map_or(0, |m| row.member.path.len().saturating_sub(m.path.len()));
                // below() strips the prefix but preserves the global leaf index.
                // Move the complete leaf so a later rule can return to this home.
                if let Some(index) = row.member.also.iter().position(|m| m.at == n.member.at) {
                    let mut others = std::mem::take(&mut row.member.also);
                    let picked = others.remove(index);
                    others.insert(0, std::mem::replace(&mut row.member, picked));
                    row.member.also = others;
                } else if row.member.at != n.member.at {
                    if depth == 0 {
                        row.member.id.clone_from(&n.member.id);
                    }
                    row.member.path.truncate(depth);
                    row.member.path.extend_from_slice(&n.member.path);
                    row.member.via.truncate(depth);
                    row.member.via.extend_from_slice(&n.member.via);
                }
                row.member.fast = n.member.fast;
            }
        }
    }
}

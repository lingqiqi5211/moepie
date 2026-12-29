use super::{
    Mode, Scheduler, Seat, Speed, Strategy,
    groups::{Defaults, Group, Member, Paused, RuleRequest},
    order::Sunk,
};
use crate::{
    allowance::Allowance,
    outage::{Rest, RestTable},
    pricing::PriceLookup,
    providers::Protocol,
};
use jiff::Timestamp;
use std::collections::{HashMap, HashSet};
mod pool;
use crate::outage::{Reason, Scope};

/// One credential in user order. No raw credentials or headers.
#[derive(Default, Clone)]
pub struct Candidate<'a> {
    /// Stable account or key ID used by RestTable, samples and Sink.
    pub key: &'a str,
    /// Optional distinct legacy pool identity (primary login or single key).
    pub route: &'a str,
    /// Optional distinct concurrency identity (single key).
    pub who: &'a str,
    pub agent: &'a str,
    pub usage_agent: &'a str,
    pub allowance: Option<&'a Allowance>,
    pub weight: i32,
    pub protocol: Option<Protocol>,
    pub native: bool,
    pub free: bool,
    pub spend_credits: bool,
    pub credits_last: bool,
    pub busy: bool,
    pub speed: Option<Speed>,
    /// A caller-supplied exclusion. Unlisted credentials are tried if none list the model.
    pub skip: Option<Skip>,
}

#[derive(Default)]
pub struct Pool<'a> {
    pub routing: &'a str,
    pub sink: bool,
    pub max_accounts: usize,
    pub candidates: Vec<Candidate<'a>>,
}

pub struct Planning<'a> {
    pub now: Timestamp,
    pub rests: &'a RestTable,
    pub prices: Option<&'a dyn PriceLookup>,
    pub defaults: &'a Defaults,
    pub mode: Mode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    Held,
    Capped,
    Disabled,
    Unlisted,
    Planless,
    Unavailable,
    Paused,
    Cooling,
}

#[derive(Clone, Debug)]
pub struct Skipped {
    pub member: Member,
    pub key: String,
    pub reason: Skip,
}

#[derive(Clone, Debug)]
pub struct PlanRow {
    pub member: Member,
    pub who: String,
    pub key: String,
    pub seat: Seat,
    pub routing: String,
    pub rest: Option<Rest>,
    pub sunk: Option<Timestamp>,
    pub busy: bool,
    pub credits_last: bool,
    pub reserve: usize,
    pub aside: bool,
    pub turn: bool,
    pub share: f64,
    pub peak: bool,
    fit: u8,
    full_until: Option<Timestamp>,
    rounds: Vec<(String, String)>,
    probes: Vec<(String, bool)>,
}

impl PlanRow {
    pub fn reset_allowance(&mut self) {
        self.rest = None;
        self.full_until = None;
        self.seat.credits = false;
    }
}

#[derive(Default, Debug)]
pub struct Plan {
    pub routing: String,
    pub stays: String,
    pub depends: Option<&'static str>,
    pub rows: Vec<PlanRow>,
    pub out: Vec<Skipped>,
    pub paused: Vec<Paused>,
}
impl Plan {
    /// Keep just the earliest recovering probe after all ordering decisions.
    pub fn probe_one(&mut self) {
        let first = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| Some((i, r.rest.as_ref()?.until)))
            .min_by_key(|x| x.1)
            .map(|x| x.0);
        let mut i = 0;
        self.rows.retain(|row| {
            let keep = row.rest.is_none() || first == Some(i);
            i += 1;
            if !keep {
                self.out.push(Skipped {
                    member: row.member.clone(),
                    key: row.key.clone(),
                    reason: Skip::Cooling,
                });
            }
            keep
        });
    }
    /// Reapply after concatenating provider and fallback plans.
    pub fn rest_last(&mut self) {
        self.rows.sort_by_key(|r| {
            if r.credits_last {
                3
            } else if r.rest.is_some() {
                2
            } else {
                u8::from(r.busy)
            }
        });
    }
}

pub struct GroupSelection<'a> {
    pub group: &'a Group,
    pub members: &'a [Member],
}

struct Unit {
    name: String,
    rows: Vec<PlanRow>,
    individual: bool,
}
impl Unit {
    fn head(&self) -> &PlanRow {
        self.rows
            .iter()
            .find(|r| r.rest.is_none())
            .unwrap_or(&self.rows[0])
    }
}

struct Build<'a, 'b, F> {
    input: &'a Planning<'b>,
    resolve: F,
    aside: Vec<PlanRow>,
    out: Vec<Skipped>,
}

impl Scheduler {
    /// Use the pair from Snapshot::find. Pass the Chat pools and a default
    /// request for an editor preview. Apply rule decisions separately.
    pub fn group<'a>(
        &mut self,
        selection: GroupSelection<'_>,
        request: &RuleRequest,
        input: &Planning<'_>,
        resolve: impl FnMut(&Member) -> Pool<'a>,
    ) -> Plan {
        let GroupSelection { group: g, members } = selection;
        let mut query = request.clone();
        query.at = Some(input.now);
        let (live, paused) = g.paused_out(members, &query);
        let mut build = Build {
            input,
            resolve,
            aside: vec![],
            out: vec![],
        };
        let active: HashSet<_> = live.iter().map(|m| &m.path).collect();
        for m in members.iter().filter(|m| !active.contains(&m.path)) {
            build.out.push(Skipped {
                member: m.clone(),
                key: String::new(),
                reason: Skip::Paused,
            });
        }
        let mut rows = self.level(g, &live, 0, &mut build);
        rows.extend(build.aside);
        let depends = match g.routing.as_str() {
            "manual" => Some("manual"),
            "fit" => Some("fit"),
            _ => None,
        };
        let mut plan = Plan {
            routing: g.routing.clone(),
            stays: g.affinity.clone(),
            depends,
            rows,
            out: build.out,
            paused,
        };
        plan.rest_last();
        if self.strategy(&g.routing) == Strategy::Weighted {
            let mut weights = HashMap::new();
            for row in plan.rows.iter().filter(|r| r.rest.is_none()) {
                let name = &row.member.id;
                weights.insert(name.clone(), f64::from(g.weight(name)));
            }
            let total: f64 = weights.values().sum();
            for row in &mut plan.rows {
                if let Some(w) = weights.get(&row.member.id) {
                    row.share = w / total;
                }
            }
        }
        plan
    }
    fn level<'a>(
        &mut self,
        g: &Group,
        ms: &[Member],
        depth: usize,
        build: &mut Build<'_, '_, impl FnMut(&Member) -> Pool<'a>>,
    ) -> Vec<PlanRow> {
        let strategy = if g.routing == "manual" {
            Strategy::Smart
        } else {
            self.strategy(&g.routing)
        };
        let mut units = vec![];
        let mut i = 0;
        while i < ms.len() {
            let m = &ms[i];
            let name = m.path.get(depth).unwrap_or(&m.id);
            i += 1;
            let rows = if let Some(sub) = m.via.get(depth) {
                let start = i - 1;
                while i < ms.len() && ms[i].via.len() > depth && ms[i].path.get(depth) == Some(name)
                {
                    i += 1;
                }
                self.level(sub, &ms[start..i], depth + 1, build)
            } else {
                let pool = (build.resolve)(m);
                let own = matches!(strategy, Strategy::Ordered | Strategy::Weighted)
                    || !pool.routing.is_empty() && pool.routing != g.routing;
                let mut parts = self.split(m, pool, build.input, own);
                build.out.append(&mut parts.out);
                build.aside.append(&mut parts.aside);
                if !own {
                    for mut row in parts.rows {
                        row.routing.clone_from(&g.routing);
                        units.push(Unit {
                            name: name.clone(),
                            rows: vec![row],
                            individual: true,
                        });
                    }
                    continue;
                }
                parts.rows
            };
            if !rows.is_empty() {
                units.push(Unit {
                    name: name.clone(),
                    rows,
                    individual: false,
                });
            }
        }
        let mut rows = self.order_units(g, strategy, units, build.input.mode);
        if g.policy(build.input.defaults).sink && g.routing != "manual" {
            self.sink_last(strategy, &mut rows);
        }
        rows
    }

    fn order_units(
        &mut self,
        g: &Group,
        strategy: Strategy,
        units: Vec<Unit>,
        mode: Mode,
    ) -> Vec<PlanRow> {
        if strategy == Strategy::Ordered || units.len() < 2 && strategy != Strategy::Weighted {
            return units.into_iter().flat_map(|u| u.rows).collect();
        }
        let pool = format!("group/{}", g.id);
        let heads: Vec<_> = units
            .iter()
            .map(|u| {
                let mut seat = u.head().seat.clone();
                if strategy == Strategy::Weighted {
                    seat.key.clone_from(&u.name);
                    seat.weight = g.weight(&u.name);
                }
                seat
            })
            .collect();
        let mut order = self.order(&pool, strategy, &heads, mode);
        if !strategy.exact() && strategy != Strategy::Weighted {
            order.indices.sort_by_key(|&i| units[i].head().fit);
        }
        let mut rows = vec![];
        let mut units = units;
        for (pos, i) in order.indices.into_iter().enumerate() {
            let turn = pos == 0 && units.len() > 1;
            let u = &mut units[i];
            if turn
                && (strategy == Strategy::Weighted || strategy == Strategy::Rotate && u.individual)
            {
                u.rows[0].turn = true;
            }
            for mut r in u.rows.drain(..) {
                if mode == Mode::Advance {
                    if let Some(probed) = order.probe {
                        r.probes.push((pool.clone(), probed));
                    }
                    if strategy == Strategy::Weighted {
                        r.rounds.push((pool.clone(), u.name.clone()));
                    }
                }
                rows.push(r);
            }
        }
        rows
    }
    pub fn provider(&mut self, member: &Member, pool: Pool<'_>, input: &Planning<'_>) -> Plan {
        let routing = pool.routing.to_string();
        let mut parts = self.split(member, pool, input, true);
        parts.rows.extend(parts.aside);
        let mut p = Plan {
            routing,
            rows: parts.rows,
            out: parts.out,
            ..Default::default()
        };
        p.rest_last();
        p
    }
    /// Refund probes and transfer weight before 5d moves a kept candidate.
    pub fn kept(&mut self, plan: &Plan, index: usize) {
        let Some(kept) = plan.rows.get(index) else {
            return;
        };
        let mut refunded = HashSet::new();
        for (pool, probed) in plan.rows.iter().flat_map(|r| &r.probes) {
            if refunded.insert(pool) {
                self.probe_kept(pool, *probed);
            }
        }
        for (pool, from) in &plan.rows[0].rounds {
            if let Some((_, to)) = kept.rounds.iter().find(|(id, _)| id == pool)
                && from != to
            {
                self.move_round(pool, from, to);
            }
        }
    }
    pub fn sink(&mut self, key: &str, now: Timestamp) {
        if self.sunk.len() >= self.next_sweep.max(super::HISTORY_BATCH)
            && !self.sunk.contains_key(key)
        {
            // Retire identities absent from plans for 45 days, the point at
            // which the hourly usage multiplier has also fallen to zero.
            const IDLE: i64 = 45 * 86400;
            self.sunk
                .retain(|_, s| now.as_second() - s.seen.as_second() < IDLE);
            self.next_sweep = self.sunk.len() + super::HISTORY_BATCH;
        }
        self.sequence += 1;
        self.sunk.insert(
            key.into(),
            Sunk {
                sequence: self.sequence,
                at: now,
                seen: now,
            },
        );
    }
    pub fn unsink(&mut self, key: &str, all_models: bool) {
        self.sunk.remove(key);
        if all_models {
            let prefix = format!("{key}/");
            self.sunk.retain(|k, _| !k.starts_with(&prefix));
        }
    }
    fn sink_last(&self, strategy: Strategy, rows: &mut [PlanRow]) {
        if matches!(strategy, Strategy::Weighted | Strategy::Rotate) {
            return;
        }
        let sunk = |r: &PlanRow| {
            self.sunk
                .get(&format!("{}/{}", r.key, r.member.model))
                .or_else(|| self.sunk.get(&r.key))
                .map(|s| (s.sequence, s.at))
        };
        for row in rows.iter_mut() {
            row.sunk = sunk(row).map(|s| s.1);
        }
        rows.sort_by_cached_key(|r| sunk(r).map(|s| s.0));
    }
    pub fn note_rest(
        &mut self,
        row: &PlanRow,
        rest: &Rest,
        shared_openrouter_free: bool,
        now: Timestamp,
    ) {
        match rest.reason {
            Reason::Quota | Reason::Credit if rest.scope() == Scope::Account => {
                self.drained(&row.seat.key)
            }
            Reason::Rate if !shared_openrouter_free && row.full_until.is_none_or(|t| t <= now) => {
                self.sink(&rest.key, now)
            }
            _ => (),
        }
    }
}

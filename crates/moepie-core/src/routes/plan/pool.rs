use super::*;
use crate::{allowance::FRESH_PACE, outage::Target};

#[derive(Default)]
pub(super) struct Parts {
    pub rows: Vec<PlanRow>,
    pub aside: Vec<PlanRow>,
    pub out: Vec<Skipped>,
}

fn key_fit(c: &Candidate<'_>, model: &str) -> u8 {
    let Some(protocol) = c.protocol else {
        return 0;
    };
    let name = model
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let anthropic = protocol == Protocol::Messages;
    if name.starts_with("claude") {
        return if anthropic { 0 } else { 2 };
    }
    if name.starts_with("gpt-")
        || name.contains("codex")
        || matches!(name.as_bytes(), [b'o', b'1'..=b'9', ..])
    {
        return if anthropic { 2 } else { 0 };
    }
    u8::from(!c.native)
}

impl Scheduler {
    /// Materialize a deferred credential without consuming a scheduling turn.
    pub fn row(
        &self,
        member: &Member,
        c: &Candidate<'_>,
        routing: &str,
        p: &Planning<'_>,
    ) -> PlanRow {
        let now = p.now;
        let model = &member.model;
        let rest = p
            .rests
            .active(
                Target {
                    key: c.key,
                    model,
                    ..Default::default()
                },
                now,
            )
            .cloned();
        // A free offering outranks priced and unknown offers even when
        // the ledger retains a nonzero historical rate for this model.
        let price = if c.free {
            Some(crate::pricing::Price::default())
        } else {
            p.prices
                .and_then(|prices| prices.price(&member.provider, model, now))
        };
        let agent = if c.usage_agent.is_empty() {
            c.agent
        } else {
            c.usage_agent
        };
        let account = !c.agent.is_empty();
        let mut seat = Seat {
            key: if c.route.is_empty() { c.key } else { c.route }.into(),
            known: c.allowance.is_some(),
            learns: c.allowance.is_none() && c.agent == "claude",
            pace: if account { FRESH_PACE } else { 0. },
            weight: c.weight.max(1),
            resting: rest.is_some(),
            spent: rest
                .as_ref()
                .is_some_and(|r| matches!(r.reason, Reason::Quota | Reason::Credit)),
            tokens: self.samples.tokens(c.key, now),
            free: c.free,
            speed: c
                .speed
                .unwrap_or_else(|| self.samples.speed(c.key, model, now)),
            price: price.as_ref().map(|price| price.at(0, now)),
            ..Default::default()
        };
        let mut full_until = None;
        if let Some(a) = c.allowance {
            seat.used = a.for_model(model, now).0;
            seat.soon = a.renewal(model, now);
            seat.unreached = a.unreached(model, now);
            seat.lapse = a.lapse(model, now);
            seat.pace = a.pace(model, now).0;
            seat.credits = account && agent == "codex" && c.spend_credits && a.on_credits();
            let owner = if account { agent } else { &member.provider };
            seat.wallet = a
                .left(model)
                .map(|(left, unit)| (format!("{owner}\0{unit}"), left));
            if !seat.credits && (account || !a.on_credits()) {
                let share = Strategy::builtin(routing)
                    .unwrap_or(Strategy::Smart)
                    .spent_share();
                full_until = a.full(model, share, now);
            }
        }
        PlanRow {
            member: member.clone(),
            who: if c.who.is_empty() { c.key } else { c.who }.into(),
            key: c.key.into(),
            seat,
            routing: routing.into(),
            rest,
            sunk: None,
            busy: c.busy,
            credits_last: c.credits_last,
            reserve: 0,
            aside: false,
            turn: false,
            share: 0.,
            peak: price.is_some_and(|price| price.peak.active(now)),
            fit: key_fit(c, model),
            full_until,
            rounds: vec![],
            probes: vec![],
        }
    }

    pub(super) fn split(
        &mut self,
        m: &Member,
        pool: Pool<'_>,
        p: &Planning<'_>,
        own: bool,
    ) -> Parts {
        let mut parts = Parts::default();
        let fallback = pool
            .candidates
            .iter()
            .map(|c| c.skip)
            .filter(|s| matches!(s, None | Some(Skip::Unlisted | Skip::Planless)))
            .min_by_key(|s| match s {
                None => 0,
                Some(Skip::Unlisted) => 1,
                _ => 2,
            })
            .flatten();
        let mut live = vec![];
        for c in &pool.candidates {
            // A model-specific sink can mask a still-live account sink.
            // Refresh both without changing their sequence or trace time.
            if !self.sunk.is_empty() && p.mode == Mode::Advance {
                for key in [c.key, &format!("{}/{}", c.key, m.model)] {
                    if let Some(s) = self.sunk.get_mut(key) {
                        s.seen = s.seen.max(p.now);
                    }
                }
            }
            if let Some(reason) = c.skip
                && c.skip != fallback
            {
                parts.out.push(Skipped {
                    member: m.clone(),
                    key: c.key.into(),
                    reason,
                });
            } else {
                live.push((c, self.row(m, c, pool.routing, p)));
            }
        }
        // Reserve by user rank among awake accounts, then among resting ones.
        // The primary protocol still comes from the best fit across all ranks.
        let protocol = live
            .iter()
            .min_by_key(|(_, r)| r.fit)
            .and_then(|(c, _)| c.protocol);
        let n = pool.max_accounts.min(1000);
        if n > 0 && n < live.len() {
            let mut ranks: Vec<_> = (0..live.len()).collect();
            ranks.sort_by_key(|&i| live[i].1.rest.is_some());
            for &i in &ranks[n..] {
                live[i].1.reserve = n;
            }
        }
        let mut reserve = vec![];
        for (c, mut row) in live {
            row.aside = c.protocol != protocol || row.reserve > 0;
            if row.reserve > 0 {
                reserve.push(row);
            } else if row.aside {
                parts.aside.push(row);
            } else {
                parts.rows.push(row);
            }
        }
        parts.aside.sort_by_key(|r| r.fit);
        parts.aside.extend(reserve);
        if own {
            let strategy = self.strategy(pool.routing);
            if parts.rows.len() > 1 {
                let seats: Vec<_> = parts.rows.iter().map(|r| r.seat.clone()).collect();
                let order = self.order(&m.provider, strategy, &seats, p.mode);
                let mut rows: Vec<_> = parts.rows.drain(..).map(Some).collect();
                for i in order.indices {
                    let Some(mut r) = rows[i].take() else {
                        continue;
                    };
                    if p.mode == Mode::Advance {
                        if let Some(probed) = order.probe {
                            r.probes.push((m.provider.clone(), probed));
                        }
                        if strategy == Strategy::Weighted {
                            r.rounds.push((m.provider.clone(), r.seat.key.clone()));
                        }
                    }
                    parts.rows.push(r);
                }
                parts.rows[0].turn = matches!(strategy, Strategy::Rotate | Strategy::Weighted);
            }
            if pool.sink && pool.routing != "manual" {
                self.sink_last(strategy, &mut parts.rows);
            }
        }
        parts
    }
}

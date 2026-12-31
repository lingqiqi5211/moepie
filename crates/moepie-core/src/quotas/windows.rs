//! Window estimates are ephemeral. The host provides one consistent view of
//! usage and prices. No account or store lock is held during the scan.
mod direct;
mod holds;
mod models;
mod outside;
mod period;
mod spend;

use super::{Card, Point, Store, Window, user_key};
use crate::{
    accounts::antigravity::timeline::Event,
    clock::Timestamp,
    pricing::{Price, PriceLookup},
    usage::{self, Record},
};
use std::{collections::BTreeMap, time::Duration};

type Lines = BTreeMap<String, Vec<Point>>;

/// Visit local calls with original identities in [from,through]. Return the
/// earliest local gateway record, even when it predates the requested slice.
/// Additional local session rows use source `log` and the same ID namespace.
pub trait Ledger: Send + Sync {
    fn scan(
        &self,
        from: Timestamp,
        through: Timestamp,
        visit: &mut dyn FnMut(Timestamp, Record),
    ) -> Result<Option<Timestamp>, usage::Error>;
    fn switches(&self, _from: Timestamp) -> Vec<Event> {
        Vec::new()
    }
}

/// `id` is the stable, unescaped local account ID. An ambiguous legacy
/// subscription has no ID and cannot be selected by direct-call inference.
pub struct Target<'a> {
    pub card: &'a mut Card,
    pub id: &'a str,
}

pub struct Report<'a> {
    pub ledger: &'a dyn Ledger,
    pub prices: &'a dyn PriceLookup,
    pub store: &'a Store,
    pub now: Timestamp,
}

#[derive(Clone)]
struct Call {
    at: Timestamp,
    elapsed: Duration,
    model: String,
    tokens: i64,
    cache_read: i64,
    cache_write: i64,
    cost: Option<f64>,
    direct: bool,
    success: bool,
}

struct Api<'a>(&'a dyn PriceLookup);
impl PriceLookup for Api<'_> {
    fn price(&self, p: &str, m: &str, at: Timestamp) -> Option<Price> {
        self.0.api_price(p, m, at)
    }
}

impl Call {
    fn of(at: Timestamp, row: &Record, prices: &Api<'_>) -> Self {
        // The amount charged to this user may include a negotiated rate or
        // free traffic. The estimate uses the equivalent public API cost.
        let cost = crate::pricing::Tokens {
            input: row.input,
            output: row.output,
            read: row.cache_read,
            write: row.cache_write,
            hourly: row.cache_write_1h,
        }
        .quote(
            prices,
            crate::pricing::BillingModel {
                provider: row.price_id(),
                model: &row.model,
                served: &row.served,
            },
            at,
            None,
        )
        .cost_usd;
        Self {
            at,
            elapsed: Duration::from_millis(row.ms.max(0) as u64),
            model: row.model.clone(),
            tokens: row.input.saturating_add(row.output),
            cache_read: row.cache_read,
            cache_write: row.cache_write,
            cost,
            direct: row.source == "log",
            success: row.status < 400,
        }
    }
}

struct Histories(BTreeMap<String, Lines>);
impl Histories {
    fn get(&self, card: &Card) -> Option<&Lines> {
        self.0
            .get(&format!("{}|{}", card.provider, user_key(&card.user)))
    }
    fn points(&self, card: &Card, w: &Window) -> &[Point] {
        self.get(card)
            .and_then(|lines| lines.get(&w.line()))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
}

struct Buckets<'a> {
    entries: BTreeMap<String, Vec<usize>>,
    calls: Vec<Vec<Call>>,
    prices: Api<'a>,
}
impl<'a> Buckets<'a> {
    fn new(targets: &[Target<'_>], prices: &'a dyn PriceLookup) -> Self {
        let mut entries = BTreeMap::<String, Vec<usize>>::new();
        for (i, t) in targets.iter().enumerate() {
            let card = &t.card;
            if card.balance.is_empty()
                && card.error.is_empty()
                && card.from.is_empty()
                && !card.gateway_key
                && !card.windows.is_empty()
            {
                entries.entry(card.provider.clone()).or_default().push(i);
            }
        }
        Self {
            entries,
            calls: vec![vec![]; targets.len()],
            prices: Api(prices),
        }
    }
    fn add(&mut self, targets: &[Target<'_>], at: Timestamp, r: Record) {
        let Some(indices) = self.entries.get(r.provider.as_str()) else {
            return;
        };
        let name = if r.account().is_empty() {
            &r.provider_key_name
        } else {
            r.account()
        };
        let selected = indices.iter().copied().filter(|&i| {
            let t = &targets[i];
            if t.card.kind == "subscription" && !r.account_id.is_empty() && !t.id.is_empty() {
                return r.account_id == t.id;
            }
            if t.card.kind == "plan" && !r.provider_key_id.is_empty() && !t.id.is_empty() {
                return r.provider_key_id == t.id;
            }
            if t.card.user.is_empty() {
                return indices.len() == 1;
            }
            user_key(&t.card.user) == user_key(name)
        });
        let mut converted = None;
        for i in selected {
            let call = converted.get_or_insert_with(|| Call::of(at, &r, &self.prices));
            self.calls[i].push(call.clone());
        }
    }
}

impl Report<'_> {
    /// Only call on the host's blocking pool, with private copies of the
    /// visible local cards. The raw cards endpoint bypasses this operation.
    pub fn fill(&self, targets: &mut [Target<'_>]) -> Result<(), usage::Error> {
        let hist = Histories(self.store.window_history(targets.iter().map(|t| &*t.card)));
        self.calculate(targets, self.now, &hist, false)
    }

    fn calculate(
        &self,
        targets: &mut [Target<'_>],
        through: Timestamp,
        hist: &Histories,
        historical: bool,
    ) -> Result<(), usage::Error> {
        let mut buckets = Buckets::new(targets, self.prices);
        if buckets.entries.is_empty() {
            return Ok(());
        }
        let from = since(targets, hist, through, historical);
        let mut first = None;
        if let Some(from) = from {
            let aliases: Vec<_> = targets.iter().map(|t| [t.card.user.as_str()]).collect();
            let accounts: Vec<_> = targets
                .iter()
                .zip(&aliases)
                .filter(|(t, _)| t.card.kind == "subscription" && !historical)
                .map(|(t, names)| direct::Account {
                    card: t.card,
                    id: t.id,
                    aliases: names,
                })
                .collect();
            let events = if accounts.iter().any(|a| a.card.provider == "antigravity") {
                self.ledger.switches(from)
            } else {
                vec![]
            };
            let mut local = direct::Direct::new(&accounts, hist, events, through);
            first = self.ledger.scan(from, through, &mut |at, r| {
                if at < from
                    || at > through
                    || r.is_rejected()
                    || r.handed_on
                    || !r.computer.is_empty()
                    || r.input.saturating_add(r.output) <= 0
                {
                    return;
                }
                match r.source.as_str() {
                    "reported" | "probe" | "search" | "mcp" => {}
                    "log" => local.push_log(at, r),
                    _ => {
                        if !accounts.is_empty() {
                            local.remember_gateway(&r);
                        }
                        buckets.add(targets, at, r);
                    }
                }
            })?;
            if let Some(at) = local.finish(|at, row| buckets.add(targets, at, row)) {
                first = Some(first.map_or(at, |prev| prev.min(at)));
            }
        }
        let empty = Lines::new();
        let sole: Vec<_> = targets
            .iter()
            .map(|t| {
                buckets
                    .entries
                    .get(t.card.provider.as_str())
                    .is_some_and(|v| v.len() == 1)
            })
            .collect();
        for ((t, mut calls), sole) in targets.iter_mut().zip(buckets.calls).zip(sole) {
            calls.sort_by_key(|c| c.at);
            let lines = hist.get(t.card).unwrap_or(&empty);
            holds::Account {
                lines,
                first,
                calls: &calls,
                sole,
                historical,
            }
            .fill(t.card, through);
        }
        Ok(())
    }

    /// Build one result for each window at its last reading in the completed
    /// period [from,to). Shorter cycles are not added together.
    pub fn historical(
        &self,
        cards: &[Card],
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Vec<Card>, usage::Error> {
        if from >= to || to > self.now {
            return Err(usage::Error::Invalid("window period"));
        }
        let mut output = Vec::new();
        let hist = Histories(self.store.window_history(cards.iter()));
        for c in cards
            .iter()
            .filter(|c| c.from.is_empty() && !c.user.is_empty())
        {
            let Some(history) = hist.get(c) else { continue };
            for w in &c.windows {
                if w.unlimited || w.aside || !w.pool.is_empty() || !w.family.is_empty() {
                    continue;
                }
                let Some(p) = history
                    .get(&w.name)
                    .and_then(|ps| ps.iter().rev().find(|p| p.at >= from && p.at < to))
                else {
                    continue;
                };
                let (Some(start), Some(end)) = (p.start, p.resets_at) else {
                    continue;
                };
                if start >= end {
                    continue;
                }
                let window = Window {
                    used: 100. - p.left,
                    resets_at: Some(end),
                    reset_secs: 0,
                    span: end.duration_since(start).unsigned_abs(),
                    holds: None,
                    routed: None,
                    holds_why: String::new(),
                    spend: None,
                    spend_why: String::new(),
                    starts_at: None,
                    not_read_since: None,
                    ..w.clone()
                };
                output.push(Card {
                    provider: c.provider.clone(),
                    user: c.user.clone(),
                    balance: c.balance.clone(),
                    read_at: Some(p.at),
                    windows: vec![window],
                    ..Default::default()
                });
            }
        }
        // Ledger scans include their last instant. An answer exactly at `to`
        // must not turn an earlier call into evidence of extra credit use.
        let through = to
            .checked_sub(Duration::from_nanos(1))
            .map_err(|_| usage::Error::Invalid("window period"))?;
        self.calculate(
            &mut output
                .iter_mut()
                .map(|card| Target { card, id: "" })
                .collect::<Vec<_>>(),
            through,
            &hist,
            true,
        )?;
        Ok(output)
    }
}

fn since(
    targets: &[Target<'_>],
    hist: &Histories,
    now: Timestamp,
    historical: bool,
) -> Option<Timestamp> {
    let mut start = None;
    for t in targets {
        let c = &t.card;
        if !c.error.is_empty() || !c.from.is_empty() || !c.balance.is_empty() {
            continue;
        }
        let at = period::read_at(c, now);
        for w in &c.windows {
            if w.unlimited || w.not_read_since.is_some() {
                continue;
            }
            let points = hist.points(c, w);
            let mut candidate = period::bounds(w, at, points).ok();
            if !historical
                && !spend::short(w)
                && points.len() >= 4
                && spend::candidate(c, w, at, None)
            {
                candidate = candidate
                    .into_iter()
                    .chain(points.first().map(|p| p.at))
                    .min();
            }
            start = start.into_iter().chain(candidate).min();
        }
    }
    start.map(|at| {
        if historical {
            at
        } else {
            at.checked_sub(Duration::from_secs(86400))
                .unwrap_or(Timestamp::MIN)
        }
    })
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/quota_report.rs"]
mod report_tests;
#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/quota_windows.rs"]
mod tests;

//! In-memory refusal facts. Scope is derived here, never assembled by a caller.
use super::{Route, effort, fields, prefill};
use moepie_protocol::{Protocol, array, string};
use serde_json::Value;
use serde_json::value::{RawValue, to_raw_value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};

/// Keep original JSON tokens for untouched subtrees, including large tool arguments.
/// The parsed Value is for comparison only. Never round-trip a whole request via f64.
pub(super) fn encode(body: &[u8], old: &Value, new: &Value) -> Option<Vec<u8>> {
    let raw: &RawValue = serde_json::from_slice(body).ok()?;
    Some(merge(raw, old, new)?.get().as_bytes().to_vec())
}
fn merge(raw: &RawValue, old: &Value, new: &Value) -> Option<Box<RawValue>> {
    if old == new {
        return Some(raw.to_owned());
    }
    if let (Some(before), Some(after)) = (old.as_object(), new.as_object()) {
        let fields: BTreeMap<String, &RawValue> = serde_json::from_str(raw.get()).ok()?;
        let mut out = BTreeMap::new();
        for (key, value) in after {
            let field = match before.get(key) {
                Some(prev) => merge(fields.get(key)?, prev, value)?,
                None => to_raw_value(value).ok()?,
            };
            out.insert(key, field);
        }
        return to_raw_value(&out).ok();
    }
    if let (Some(before), Some(after)) = (old.as_array(), new.as_array()) {
        let list: Vec<&RawValue> = serde_json::from_str(raw.get()).ok()?;
        let mut out = Vec::with_capacity(after.len());
        let mut at = 0;
        for (index, value) in after.iter().enumerate() {
            if before.len() < after.len()
                && value["type"] == "configuration_update"
                && before.get(at) != Some(value)
            {
                out.push(to_raw_value(value).ok()?);
                continue;
            }
            let skip = before.len().saturating_sub(at + after.len() - index);
            if skip > 0
                && let Some(i) = before[at..=at + skip].iter().position(|v| v == value)
            {
                at += i;
            }
            out.push(match before.get(at) {
                Some(prev) => merge(list[at], prev, value)?,
                None => to_raw_value(value).ok()?,
            });
            at += 1;
        }
        return to_raw_value(&out).ok();
    }
    to_raw_value(new).ok()
}

/// The alternate spelling is the sole edit. Only replace the key that owns
/// the top-level raw value, never a nested key or a string in user content.
pub(super) fn rename(body: &[u8], to: &str) -> Option<Vec<u8>> {
    let map: BTreeMap<String, &RawValue> = serde_json::from_slice(body).ok()?;
    if map.contains_key(to) {
        return None;
    }
    let from = fields::opposite(to);
    let raw = map.get(from)?.get();
    let at = raw.as_ptr() as usize - body.as_ptr() as usize;
    let s = std::str::from_utf8(&body[..at])
        .ok()?
        .trim_end()
        .strip_suffix(':')?
        .trim_end()
        .strip_suffix('"')?;
    let i = s.strip_suffix(from)?.len();
    Some([&body[..i], to.as_bytes(), &body[s.len()..]].concat())
}

const HOUR: i64 = 3_600_000;
pub const LIMIT: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fact {
    Optional(&'static str),
    Sampling(&'static str),
    Message(&'static str),
    Strict,
    Passthrough(String),
    Token(&'static str),
    Output(u64),
    Filled,
    Forced,
    NoChannel,
    Endpoint,
    Prefill,
    Beta(String),
    Shape(prefill::Shape),
    Bound([u8; 32]),
    Off,
    Level(String),
    Enabled,
    NoUpdates,
    Account {
        refused: Vec<String>,
        takes: Vec<String>,
    },
}

#[derive(PartialEq, Eq)]
struct Scope {
    provider: String,
    wire: Option<Protocol>,
    model: Option<String>,
    account: Option<String>,
}

impl Fact {
    fn scope(&self, r: Route<'_>) -> Scope {
        use Fact::*;
        let (wire, model, account) = match self {
            Output(_) | Sampling(_) => (None, Some(r.model), None),
            Account { .. } | NoUpdates => (None, Some(r.model), r.account),
            Bound(_) => (None, None, r.account),
            Prefill | Forced | Filled | NoChannel | Endpoint | Off | Level(_) | Enabled => {
                (Some(r.wire), Some(r.model), None)
            }
            _ => (Some(r.wire), None, None),
        };
        Scope {
            provider: r.provider.into(),
            wire,
            model: model.map(str::to_owned),
            account: account.map(str::to_owned),
        }
    }

    fn same_slot(&self, other: &Self) -> bool {
        use Fact::*;
        matches!(
            (self, other),
            (Output(_), Output(_))
                | (Token(_), Token(_))
                | (Account { .. }, Account { .. })
                | (NoChannel | Endpoint, NoChannel | Endpoint)
        ) || self == other
    }

    fn merge(&mut self, old: &Self) {
        match (self, old) {
            (Self::Output(n), Self::Output(previous)) => *n = (*n).min(*previous),
            (
                Self::Account { refused, takes },
                Self::Account {
                    refused: prev,
                    takes: known,
                },
            ) => {
                for e in prev {
                    if !refused.contains(e) {
                        refused.push(e.clone());
                    }
                }
                if takes.is_empty() {
                    takes.clone_from(known);
                }
            }
            _ => (),
        }
    }
}

impl Scope {
    fn matches(&self, r: Route<'_>, f: &Fact) -> bool {
        self.provider == r.provider
            && self.wire.is_none_or(|w| w == r.wire)
            && self.model.as_deref().is_none_or(|m| m == r.model)
            && (!matches!(f, Fact::Account { .. } | Fact::Bound(_) | Fact::NoUpdates)
                || self.account.as_deref() == r.account)
    }
}
struct Entry {
    scope: Scope,
    fact: Fact,
    until: i64,
}

/// Unix milliseconds. Expired entries are invisible immediately, reclaimed on write.
/// Oldest writes leave first, including when a caller supplies identical timestamps.
#[derive(Default)]
pub struct Table(VecDeque<Entry>);
impl Table {
    pub fn remember(&mut self, r: Route<'_>, facts: &[Fact], now: i64) {
        self.0.retain(|e| e.until > now);
        for mut fact in facts.iter().cloned() {
            let scope = fact.scope(r);
            if let Some(i) = self
                .0
                .iter()
                .position(|e| e.scope == scope && e.fact.same_slot(&fact))
            {
                if fact == Fact::NoChannel && self.0[i].fact == Fact::Endpoint {
                    continue;
                }
                fact.merge(&self.0.remove(i).unwrap().fact);
            }
            let ttl = match fact {
                Fact::NoChannel => 300_000,
                Fact::Account { .. } => HOUR + 1,
                _ => 24 * HOUR,
            };
            if self.0.len() == LIMIT {
                self.0.pop_front();
            }
            self.0.push_back(Entry {
                scope,
                fact,
                until: now.saturating_add(ttl),
            });
        }
    }
    /// Return an owned snapshot so request editing never holds the table lock.
    pub fn known(&self, r: Route<'_>, now: i64) -> Vec<Fact> {
        self.0
            .iter()
            .filter(|e| e.until > now && e.scope.matches(r, &e.fact))
            .map(|e| e.fact.clone())
            .collect()
    }
}

/// Retain earlier level refusals within a request, independently of table eviction.
pub(super) fn exclude(facts: &mut Vec<Fact>, mask: &mut u8) {
    let [Fact::Level(current)] = facts.as_slice() else {
        return;
    };
    let Some(i) = effort::LEVELS.iter().position(|e| *e == current) else {
        return;
    };
    *mask |= 1 << i;
    for (j, e) in effort::LEVELS.iter().enumerate() {
        if j != i && *mask & (1 << j) != 0 {
            facts.push(Fact::Level((*e).into()));
        }
    }
}

pub fn takes(facts: &[Fact], effort: &str, listed: Option<&[String]>) -> bool {
    if effort.is_empty() {
        return true;
    }
    for f in facts {
        if let Fact::Account { refused, takes } = f {
            if refused.iter().any(|e| e == effort) {
                return false;
            }
            if !takes.is_empty() {
                return takes.iter().any(|e| e == effort);
            }
        }
    }
    listed.is_none_or(|ls| ls.iter().any(|e| e == effort))
}

pub(super) fn digest<'a>(fields: impl Iterator<Item = &'a [u8]>) -> [u8; 32] {
    let mut h = Sha256::new();
    for f in fields {
        h.update((f.len() as u64).to_be_bytes());
        h.update(f);
    }
    h.finalize().into()
}

fn key(b: &Value) -> Option<[u8; 32]> {
    let kind = string(&b["type"]);
    if !matches!(kind, "thinking" | "redacted_thinking") {
        return None;
    }
    let data = ["signature", "data", "thinking"]
        .into_iter()
        .map(|k| string(&b[k]))
        .find(|s| !s.is_empty())?;
    Some(digest([kind.as_bytes(), data.as_bytes()].into_iter()))
}

fn position(s: &str) -> Option<(usize, usize)> {
    let (_, rest) = s.split_once("messages.")?;
    let (m, b) = rest.split_once(".content.")?;
    Some((
        m.parse().ok()?,
        b.split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()?,
    ))
}

pub(super) fn bound(v: &Value, msg: &str, out: &mut Vec<Fact>) {
    let lower = msg.to_ascii_lowercase().replace('`', "");
    if ![
        "invalid signature in thinking block",
        "bound to a different conversation",
        "not created in this conversation",
        "invalid data in redacted_thinking block",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        return;
    }
    let messages = &v["messages"];
    let start = position(msg)
        .filter(|&(m, b)| key(&messages[m]["content"][b]).is_some())
        .unwrap_or_default();
    for (m, item) in array(messages).iter().enumerate() {
        for (b, block) in array(&item["content"]).iter().enumerate() {
            if (m, b) >= start
                && let Some(hash) = key(block)
            {
                out.push(Fact::Bound(hash));
            }
        }
    }
}

fn drop_bound(v: &mut Value, facts: &[Fact]) {
    let refused: std::collections::HashSet<_> = facts
        .iter()
        .filter_map(|f| match f {
            Fact::Bound(h) => Some(*h),
            _ => None,
        })
        .collect();
    if refused.is_empty() {
        return;
    }
    if let Some(ms) = v["messages"].as_array_mut() {
        ms.retain_mut(|m| {
            let Some(bs) = m.get_mut("content").and_then(Value::as_array_mut) else {
                return true;
            };
            let was_empty = bs.is_empty();
            bs.retain(|b| key(b).is_none_or(|k| !refused.contains(&k)));
            was_empty || !bs.is_empty()
        });
    }
}

/// Replay learned edits after normal protocol preparation. Account exclusions,
/// output fill, update eligibility and endpoint selection are checked before it.
pub(super) fn apply(v: &mut Value, r: Route<'_>, facts: &[Fact], sent: &super::Sent<'_>) {
    fields::apply(v, r.wire, facts);
    if r.wire == Protocol::Messages {
        drop_bound(v, facts);
        prefill::shapes(v, facts);
    }
    if facts.contains(&Fact::Prefill) {
        prefill::append(v, r.wire, sent);
    }
    effort::apply(v, r.wire, facts, sent.levels);
}

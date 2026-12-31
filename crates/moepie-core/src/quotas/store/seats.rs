use super::RawMap;
use crate::quotas::{Card, user_key};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default)]
pub(super) struct Memo {
    known: BTreeMap<String, Seat>,
    bad: RawMap,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Seat {
    provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    user: String,
}

pub struct SeatCard<'a> {
    pub card: &'a mut Card,
    pub legacy_user: &'a str,
    pub glm: bool,
}

impl Memo {
    pub(super) fn load(rows: RawMap) -> Self {
        let mut memo = Self::default();
        for (k, raw) in rows {
            if let Ok(seat) = serde_json::from_str(raw.get()) {
                memo.known.insert(k, seat);
            } else {
                memo.bad.insert(k, raw);
            }
        }
        memo
    }

    pub(super) fn snapshot(&self) -> serde_json::Result<RawMap> {
        let mut result = self.bad.clone();
        for (k, seat) in &self.known {
            result.insert(k.clone(), serde_json::value::to_raw_value(seat)?);
        }
        Ok(result)
    }

    pub(super) fn apply(&mut self, rows: &mut [SeatCard<'_>]) -> (BTreeSet<usize>, bool) {
        let mut hidden = BTreeSet::new();
        let mut changed = false;
        for i in 0..rows.len() {
            let p = &rows[i];
            if p.card.kind != "plan" || !p.card.from.is_empty() {
                continue;
            }
            let tag = format!("{}/{}", p.card.provider, user_key(p.legacy_user));
            let matched = rows.iter().position(|b| relation(p, b) == Match::Same);
            let target = if let Some(j) = matched {
                let s = Seat {
                    provider: rows[j].card.provider.clone(),
                    user: user_key(&rows[j].card.user),
                };
                if !self.bad.contains_key(&tag) && self.known.get(&tag) != Some(&s) {
                    self.known.insert(tag, s);
                    changed = true;
                }
                Some(j)
            } else if let Some(m) = self.known.get(&tag) {
                let at = rows.iter().position(|r| {
                    subscription(r)
                        && r.card.provider == m.provider
                        && user_key(&r.card.user) == m.user
                });
                if at.is_some_and(|j| relation(p, &rows[j]) == Match::Different) {
                    self.known.remove(&tag);
                    changed = true;
                    None
                } else {
                    at
                }
            } else {
                None
            };
            let Some(j) = target else {
                continue;
            };
            let label = if p.card.user.is_empty() || p.card.user == p.card.name {
                p.card.name.clone()
            } else {
                format!("{} · {}", p.card.name, p.card.user)
            };
            hidden.insert(i);
            if rows[j].card.seat.is_empty() {
                rows[j].card.seat = label;
            }
        }
        (hidden, changed)
    }
}

#[derive(PartialEq, Eq)]
enum Match {
    Same,
    Different,
    Unknown,
}

fn subscription(row: &SeatCard<'_>) -> bool {
    row.card.kind == "subscription"
        && row.card.from.is_empty()
        && matches!(row.card.provider.as_str(), "zcode" | "zcode-plugin")
}

fn relation(a: &SeatCard<'_>, b: &SeatCard<'_>) -> Match {
    if !subscription(b) {
        return Match::Different;
    }
    if !a.glm
        || a.card.as_of.is_some()
        || b.card.as_of.is_some()
        || !a.card.error.is_empty()
        || !b.card.error.is_empty()
    {
        return Match::Unknown;
    }
    let mut found = false;
    for x in &a.card.windows {
        for y in &b.card.windows {
            if x.aside || y.aside || x.span.is_zero() || x.span != y.span {
                continue;
            }
            let Some((a, b)) = x.resets_at.zip(y.resets_at) else {
                continue;
            };
            if a != b {
                return Match::Different;
            }
            found = true;
        }
    }
    if found { Match::Same } else { Match::Unknown }
}

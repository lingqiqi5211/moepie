use super::{Query, Time, filter::requested, sum::Sum};
use moepie_core::{
    clock::Timestamp,
    usage::{Record, Row},
};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};

#[derive(Default)]
pub(super) struct Groups {
    kept: HashMap<String, Group>,
    // Rows arrive newest first. Only the IDs of later sessions are needed
    // for the distinct count. Ties within one millisecond are sorted by ID.
    overflow: std::collections::HashSet<String>,
    cutoff: Option<i64>,
}
#[derive(Default)]
struct Group {
    sum: Sum,
    rows: usize,
    first: i64,
    last: i64,
    labels: [BTreeSet<String>; 3],
}
pub(super) struct Contribution<'a> {
    pub agent: &'a str,
    pub at: Timestamp,
    pub stats: &'a Sum,
    pub listed: bool,
}

impl Groups {
    pub fn add(&mut self, q: &Query<'_>, row: &Row, contribution: Contribution<'_>) {
        let Contribution {
            agent,
            at,
            stats,
            listed,
        } = contribution;
        let kind = q.group.as_str();
        let r = &row.record;
        let key = match kind {
            "agent" => agent,
            "model" => requested(r),
            _ => &r.session,
        };
        let key = if key.is_empty() { "none" } else { key };
        let ms = at.as_millisecond();
        if kind == "session" && !q.mismatch() && key != "none" && !self.kept.contains_key(key) {
            if self.cutoff.is_some_and(|t| ms < t) {
                self.overflow.insert(key.into());
                return;
            }
            if self.kept.len() - usize::from(self.kept.contains_key("none")) >= 199 {
                self.cutoff = Some(ms);
            }
        }
        let g = self.kept.entry(key.into()).or_insert_with(|| Group {
            first: ms,
            last: ms,
            ..Default::default()
        });
        g.first = g.first.min(ms);
        g.last = g.last.max(ms);
        g.sum.merge(stats);
        g.rows += usize::from(listed);
        for (set, v) in g.labels.iter_mut().zip([agent, &r.provider, &r.model]) {
            if !v.is_empty() && !set.contains(v) {
                set.insert(v.to_owned());
            }
        }
    }
    pub fn finish(self, q: &Query<'_>, t: Time<'_>, out: &mut Value) {
        let sessions = q.group == "session";
        let mut groups: Vec<_> = self.kept.into_iter().filter(|(_, g)| g.rows > 0).collect();
        let n = groups.len() + self.overflow.len();
        if n == 0 {
            return;
        }
        groups.sort_unstable_by(|(a, x), (b, y)| {
            if sessions {
                (a == "none")
                    .cmp(&(b == "none"))
                    .then_with(|| y.last.cmp(&x.last))
            } else {
                y.sum.calls().cmp(&x.sum.calls())
            }
            .then_with(|| a.cmp(b))
        });
        if groups.len() > 200 && sessions && groups.last().is_some_and(|(id, _)| id == "none") {
            let last = groups.len() - 1;
            groups.swap(199, last);
        }
        out["groupCount"] = json!(n);
        out["groups"] = Value::Array(
            groups
                .into_iter()
                .take(200)
                .map(|(id, g)| {
                    let mut v = g.sum.value();
                    v["id"] = json!(id);
                    v["rows"] = json!(g.rows);
                    for (k, ms) in [("first", g.first), ("last", g.last)] {
                        if let Ok(at) = Timestamp::from_millisecond(ms) {
                            v[k] = json!(Record::start(at, t.zone).time)
                        }
                    }
                    for (k, set) in ["agents", "providers", "models"].into_iter().zip(g.labels) {
                        if !set.is_empty() {
                            v[k] = json!(set)
                        }
                    }
                    v
                })
                .collect(),
        );
    }
}

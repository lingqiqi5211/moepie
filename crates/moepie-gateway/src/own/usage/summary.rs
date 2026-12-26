use super::sum::Sum;
use moepie_core::usage::{Record, UsageNames};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeMap as Map, BTreeSet as Set},
};

/// Non-secret presentation metadata for the pinned provider generation.
#[derive(Default)]
pub struct Provider<'a> {
    pub id: &'a str,
    pub place: &'a str,
    pub subscription: bool,
    pub account: bool,
    pub keyed: bool,
    pub free: bool,
}
#[derive(Default)]
struct Group {
    sum: Sum,
    fields: Value,
}
type Groups = Map<(String, String), Group>;
#[derive(Default)]
pub(super) struct Summary {
    sessions: Groups,
    accounts: Groups,
    keys: Groups,
    models: Groups,
    account_providers: Set<String>,
    key_providers: Set<String>,
    hosts: Map<String, Set<String>>,
}
fn add<'a>(groups: &'a mut Groups, p: &str, id: &str, sum: &Sum) -> &'a mut Group {
    let g = groups.entry((p.into(), id.into())).or_default();
    g.sum.merge(sum);
    g
}
fn list(groups: Groups) -> Value {
    let mut rows: Vec<_> = groups.into_values().collect();
    rows.sort_by(|a, b| {
        let rank = |g: &Group| (Reverse(g.sum.io_tokens()), Reverse(g.sum.calls()));
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.fields["id"].as_str().cmp(&b.fields["id"].as_str()))
    });
    Value::Array(
        rows.into_iter()
            .map(|g| {
                let mut v = g.sum.value();
                if let Value::Object(fields) = g.fields {
                    v.as_object_mut().unwrap().extend(fields);
                }
                v
            })
            .collect(),
    )
}
fn destination(place: &str) -> &str {
    place.rsplit(" as ").next().unwrap_or_default()
}
impl Summary {
    pub fn add(&mut self, r: &Record, agent: &str, s: &Sum, names: &dyn UsageNames) {
        let p = r.provider.as_str();
        let who = r.account();
        let key = &r.provider_key_id;
        if !who.is_empty() {
            self.account_providers.insert(p.into());
        }
        if !key.is_empty() {
            self.key_providers.insert(p.into());
        }
        if !r.session.is_empty() {
            let g = add(&mut self.sessions, agent, &r.session, s);
            if g.fields.is_null() {
                g.fields = json!({"id":r.session});
                if !agent.is_empty() {
                    g.fields["agent"] = json!(agent)
                }
            }
        }
        let g = add(&mut self.accounts, p, who, s);
        if g.fields.is_null() {
            g.fields =
                json!({"id":format!("{p}@{who}"),"provider":p,"name":who,"sub":p,"billing":"sub"});
            if !who.is_empty() {
                g.fields["account"] = json!(who);
            }
        }
        let g = add(&mut self.keys, p, key, s);
        if g.fields.is_null() {
            g.fields = json!({"id":format!("{p}#{key}"),"provider":p});
            if !key.is_empty() {
                g.fields["providerKeyId"] = json!(key)
            }
            if !r.provider_key_name.is_empty() {
                g.fields["providerKeyName"] = json!(r.provider_key_name)
            }
        }
        let model = names.alias(&r.model);
        let picked = r.picked();
        let name = if picked.is_empty() {
            model.to_owned()
        } else {
            format!("{model} → {}", names.alias(picked))
        };
        let host = destination(&r.host);
        if !host.is_empty() {
            self.hosts.entry(p.into()).or_default().insert(host.into());
        }
        let id = format!("{p}/{name}");
        let g = add(&mut self.models, &id, host, s);
        if g.fields.is_null() {
            g.fields = json!({"id":id,"provider":p,"model":model,"name":name,"sub":p});
            if !picked.is_empty() {
                g.fields["asked"] = json!(model);
                g.fields["model"] = json!(names.alias(picked));
            }
        }
    }
    pub fn finish(mut self, providers: &[Provider<'_>], out: &mut Value) {
        for p in providers {
            if p.account {
                self.account_providers.insert(p.id.into());
            }
            if p.keyed {
                self.key_providers.insert(p.id.into());
            }
        }
        self.accounts
            .retain(|(p, _), _| self.account_providers.contains(p));
        self.keys.retain(|(p, _), _| self.key_providers.contains(p));
        out["accounts"] = list(self.accounts);
        out["providerKeys"] = list(self.keys);
        out["sessionCount"] = json!(self.sessions.len());
        out["sessions"] = list(self.sessions);
        let mut billing = json!({"actual_cost":0.0,"actual_calls":0,"sub_value":0.0,"sub_calls":0});
        let mut models = Groups::new();
        for ((id, host), mut g) in self.models {
            let p = g.fields["provider"].as_str().unwrap_or_default().to_owned();
            let config = providers.iter().find(|c| c.id == p);
            if !host.is_empty()
                && (self.hosts[&p].len() > 1 || config.is_none_or(|c| destination(c.place) != host))
            {
                g.fields["host"] = json!(host);
                g.fields["id"] = json!(format!("{id} @ {host}"));
                g.fields["sub"] = json!(format!("{p} · {host}"));
            }
            let (kind, calls, cost) = if p == "session-unknown" {
                ("direct", "direct_calls", "direct_value")
            } else if self.account_providers.contains(&p) || config.is_some_and(|c| c.subscription)
            {
                ("sub", "sub_calls", "sub_value")
            } else {
                ("payg", "actual_calls", "actual_cost")
            };
            g.fields["billing"] = json!(kind);
            billing[calls] = json!(billing[calls].as_i64().unwrap_or_default() + g.sum.calls());
            if kind != "payg" || config.is_none_or(|c| !c.free) {
                billing[cost] = json!(billing[cost].as_f64().unwrap_or_default() + g.sum.cost());
            }
            // Rows with no stored host share the default destination's group.
            let target = add(&mut models, &p, g.fields["id"].as_str().unwrap(), &g.sum);
            target.fields = g.fields;
        }
        if billing["direct_value"].as_f64() == Some(0.) {
            billing.as_object_mut().unwrap().remove("direct_value");
        }
        if out["calls"] != 0 {
            out["billing"] = billing;
        }
        out["models"] = list(models);
    }
}

//! Reduce a single newest-first scan. Keep detail only for the requested page.
use super::{
    Data, Provider, Query,
    chart::Chart,
    filter::purpose,
    groups::{Contribution, Groups},
    sum::Sum,
    summary::Summary,
};
use moepie_core::{
    clock::Timestamp,
    usage::{Error, Row},
};
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::{BTreeMap as Map, BTreeSet as Set};

pub(super) const DIMENSIONS: [&str; 5] = ["provider", "agent", "model", "modelAt", "callerKey"];
type Kept = Map<&'static str, Set<String>>;
#[derive(Default)]
pub(super) struct Shares(Map<&'static str, Map<String, Sum>>);
impl Shares {
    pub fn add(&mut self, dim: &'static str, id: &str, s: &Sum) {
        let m = self.0.entry(dim).or_default();
        if let Some(v) = m.get_mut(id) {
            v.merge(s)
        } else {
            m.entry(id.into()).or_default().merge(s)
        }
    }
    pub fn merge(&mut self, other: &Self) {
        for (dim, m) in &other.0 {
            for (id, s) in m {
                self.add(dim, id, s)
            }
        }
    }
    fn sorted(&self, dim: &str, tokens: fn(&Sum) -> i64) -> Vec<(&String, &Sum)> {
        let mut list: Vec<_> = self.0.get(dim).into_iter().flatten().collect();
        list.sort_unstable_by_key(|(id, t)| (Reverse(tokens(t)), Reverse(t.calls()), *id));
        list
    }
    pub fn top(&self) -> Kept {
        DIMENSIONS
            .map(|k| {
                (
                    k,
                    self.sorted(k, Sum::tokens)
                        .into_iter()
                        .take(24)
                        .map(|(id, _)| id.clone())
                        .collect(),
                )
            })
            .into()
    }
    pub fn parts(&self, kept: &Kept) -> Value {
        let mut v = json!({});
        for k in DIMENSIONS {
            v[k] = json!({});
            for (id, t) in self.0.get(k).into_iter().flatten() {
                if kept[k].contains(id) {
                    v[k][id] = t.part();
                }
            }
        }
        v
    }
    fn list(&self, dim: &str, names: &Map<String, String>, tokens: fn(&Sum) -> i64) -> Vec<Value> {
        self.sorted(dim, tokens)
            .into_iter()
            .map(|(id, s)| {
                let mut v = s.value();
                v["id"] = json!(id);
                v["icon"] = json!("generic");
                v["name"] = json!(match dim {
                    "callerKey" if id == "none" => "No gateway key",
                    "callerKey" => names.get(id).unwrap_or(id),
                    _ => id,
                });
                v
            })
            .collect()
    }
    fn breakdown(&self, names: &Map<String, String>) -> Value {
        let mut v = json!({});
        for k in DIMENSIONS {
            v[k] = Value::Array(self.list(k, names, Sum::tokens))
        }
        v
    }
}
#[derive(Default)]
pub(super) struct Report {
    sum: Sum,
    via: Map<&'static str, Sum>,
    total: usize,
    rows: Vec<Value>,
    by: Shares,
    chart_by: Shares,
    selectors: Shares,
    accounts: Map<(String, String), Sum>,
    names: Map<String, String>,
    historical: Map<String, String>,
    purposes: Set<String>,
    agents: Set<String>,
    providers: Set<String>,
    groups: Groups,
    chart: Chart,
    summary: Summary,
}
fn or_none(s: &str) -> &str {
    if s.is_empty() { "none" } else { s }
}
fn named(id: &str) -> Value {
    json!({"id":id,"name":id,"icon":"generic"})
}
fn record(row: &Row, swapped: bool, label: &str, call: super::Call<'_>) -> Value {
    let r = &row.record;
    let mut v = json!(r);
    if call.held().is_some()
        && let Some(fields) = v.as_object_mut()
    {
        for k in ["err", "callerIssuerId", "archive", "attempts"] {
            fields.remove(k);
        }
        if !r.error.is_empty() {
            v["err"] = json!("request failed");
        }
    }
    v["agentName"] = json!(r.agent);
    v["providerName"] = json!(r.provider);
    v["icon"] = json!("generic");
    if !label.is_empty() {
        v["callerKeyLabel"] = json!(label)
    }
    v["cost"] = json!(row.charge.cost_usd.unwrap_or_default());
    v["priced"] = json!(row.charge.cost_usd.is_some());
    if swapped {
        v["swapped"] = json!(true)
    }
    v
}
impl Report {
    fn caller(&mut self, row: &Row, data: &Data<'_>, sum: &Sum) {
        let r = &row.record;
        let id = &r.caller_key_id;
        if id.is_empty() {
            return;
        }
        self.selectors.add("callerKey", id, sum);
        if self.names.contains_key(id) {
            return;
        }
        if !r.caller_key_name.is_empty() {
            self.historical
                .insert(id.clone(), r.caller_key_name.clone());
        }
        let name = data
            .keys
            .iter()
            .find(|(k, n)| k == id && !n.is_empty())
            .map(|(_, n)| n)
            .or_else(|| self.historical.get(id))
            .unwrap_or(id);
        self.names.insert(id.clone(), name.clone());
    }
    fn account_options(self_accounts: Map<(String, String), Sum>) -> Value {
        let mut groups: Vec<_> = self_accounts.into_iter().collect();
        groups.sort_by_key(|(_, sum)| (Reverse(sum.io_tokens()), Reverse(sum.calls())));
        let mut at = Map::new();
        let mut accounts: Vec<Value> = vec![];
        for ((provider, id), _) in groups {
            let pos = *at.entry(id.clone()).or_insert_with(|| {
                accounts.push(json!({"id":id,"providers":[]}));
                accounts.len() - 1
            });
            accounts[pos]["providers"]
                .as_array_mut()
                .unwrap()
                .push(json!(provider));
        }
        Value::Array(accounts)
    }
    pub fn add(
        &mut self,
        at: Timestamp,
        row: &Row,
        q: &Query<'_>,
        data: &Data<'_>,
    ) -> Result<(), Error> {
        let r = &row.record;
        let counted = !r.is_rejected() && !matches!(r.source.as_str(), "probe" | "mcp" | "search");
        if q.summary && (!counted || r.source == "log") {
            return Ok(());
        }
        let agent = data.names.agent(&r.agent);
        let swapped = r.swapped(data.names);
        let mut sum = Sum::default();
        sum.add(row, swapped);
        if counted {
            self.caller(row, data, &sum);
        }
        let model_at = format!("{}/{}", r.provider, r.model);
        let ids = [
            r.provider.as_str(),
            agent,
            &r.model,
            &model_at,
            or_none(&r.caller_key_id),
        ];
        if q.summary {
            self.sum.merge(&sum);
            self.summary.add(r, agent, &sum, data.names);
            self.selectors.add("agent", agent, &sum);
            return self.chart.add(at, ids, &sum, (q, data.time));
        }
        if !self.agents.contains(agent) {
            self.agents.insert(agent.into());
        }
        if !r.provider.is_empty() && !self.providers.contains(&r.provider) {
            self.providers.insert(r.provider.clone());
        }
        self.purposes.insert(purpose(&r.kind));
        let via = match r.source.as_str() {
            _ if !counted => "",
            "reported" => "reported",
            "log" => "direct",
            _ => "through",
        };
        let pick = q.selections(r, agent, via, swapped);
        let day = q.day.is_empty() || q.day == data.time.zone.to_datetime(at).date().to_string();
        if counted {
            self.facets(&pick, ids, &sum, day);
            if day && pick.via {
                self.via.entry(via).or_default().merge(&sum);
            }
            if pick.computer {
                self.selectors.add(
                    "computer",
                    if r.computer.is_empty() {
                        "this"
                    } else {
                        &r.computer
                    },
                    &sum,
                )
            }
            if pick.chart {
                self.chart.add(at, ids, &sum, (q, data.time))?;
            }
        }
        let keep = day && pick.chart;
        let detail = keep && self.total >= q.offset && self.rows.len() < q.limit;
        if counted && !r.account().is_empty() && (q.call.held().is_none() || detail) {
            self.accounts
                .entry((r.provider.clone(), r.account().into()))
                .or_default()
                .merge(&sum);
        }
        if day && !q.group.is_empty() && (counted && pick.group || keep && !q.mismatch()) {
            self.groups.add(
                q,
                row,
                Contribution {
                    agent,
                    at,
                    stats: &sum,
                    listed: keep,
                },
            );
        }
        if detail {
            let label = self.names.get(&r.caller_key_id).map_or("", String::as_str);
            self.rows.push(record(row, swapped, label, q.call))
        }
        if keep {
            self.sum.merge(&sum);
            self.total += 1;
        }
        Ok(())
    }
    fn facets(&mut self, pick: &super::filter::Selection, ids: [&str; 5], sum: &Sum, day: bool) {
        for ((dim, id), include) in DIMENSIONS.into_iter().zip(ids).zip(pick.facets) {
            if include && day {
                self.by.add(dim, id, sum);
            }
            if include && pick.split_day {
                self.chart_by.add(dim, id, sum);
            }
        }
    }
    fn base(&mut self, q: &Query<'_>, data: &Data<'_>) -> Result<Value, Error> {
        let mut out = self.sum.value();
        out["period"] = json!(q.period);
        let mut keys = self
            .selectors
            .list("callerKey", &self.names, Sum::io_tokens);
        for v in &mut keys {
            v["callerKeyId"] = v["id"].clone();
            if let Some(name) = v["id"].as_str().and_then(|id| self.historical.get(id)) {
                v["callerKeyName"] = json!(name);
            }
        }
        if !q.summary {
            keys.sort_by_key(|v| {
                data.keys
                    .iter()
                    .position(|(id, _)| v["id"] == *id)
                    .unwrap_or(usize::MAX)
            });
        }
        out["callerKeys"] = Value::Array(keys);
        std::mem::take(&mut self.chart).render(q, data.time, &mut out)?;
        Ok(out)
    }
    pub fn page(mut self, q: &Query<'_>, data: &Data<'_>) -> Result<Value, Error> {
        let mut out = self.base(q, data)?;
        out["by"] = self.by.breakdown(&self.names);
        if !q.day.is_empty() {
            out["day"] = json!(q.day);
            out["chartBy"] = self.chart_by.breakdown(&self.names);
        }
        for k in ["through", "direct", "reported"] {
            out[k] = self.via.remove(k).unwrap_or_default().value()
        }
        for (k, set) in [("providers", self.providers), ("agents", self.agents)] {
            out[k] = Value::Array(set.iter().map(|id| named(id)).collect())
        }
        out["accounts"] = Self::account_options(self.accounts);
        let computers = self.selectors.list("computer", &self.names, Sum::tokens);
        if computers.iter().any(|c| c["id"] != "this") {
            out["computers"] = Value::Array(computers);
        }
        self.groups.finish(q, data.time, &mut out);
        out["total"] = json!(self.total);
        out["offset"] = json!(q.offset.min(self.total));
        out["rows"] = Value::Array(self.rows);
        out["purposes"] = json!(self.purposes);
        Ok(out)
    }
    pub fn summary(
        mut self,
        q: &Query<'_>,
        data: &Data<'_>,
        providers: &[Provider<'_>],
    ) -> Result<Value, Error> {
        let mut out = self.base(q, data)?;
        out["agents"] = Value::Array(self.selectors.list("agent", &self.names, Sum::io_tokens));
        out["path"] = json!(if q.call.local { data.path } else { "" });
        self.summary.finish(providers, &mut out);
        Ok(out)
    }
}

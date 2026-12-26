//! Page reduction over the ledger's cursor. Keep just the selected page of
//! records. Prices, decode windows and model swaps all come from core.
use super::{Data, Query, filter::purpose};
use moepie_core::{
    clock::Timestamp,
    usage::{Error, Row},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap as Map, BTreeSet as Set};

#[derive(Default)]
struct Sum {
    calls: i64,
    errors: i64,
    input: i64,
    output: i64,
    read: i64,
    write: i64,
    reasoning: i64,
    cost: f64,
    unpriced: i64,
    extra: Map<&'static str, i64>,
}
impl Sum {
    fn add(&mut self, row: &Row, swapped: bool) {
        let r = &row.record;
        if r.is_rejected() || matches!(r.source.as_str(), "probe" | "mcp" | "search") {
            return;
        }
        self.calls += i64::from(!r.handed_on);
        self.errors += i64::from(r.failed() && !r.handed_on);
        self.input += r.input;
        self.output += r.output;
        self.read += r.cache_read;
        self.write += r.cache_write;
        self.reasoning += r.reasoning;
        self.cost += row.charge.cost_usd.unwrap_or_default();
        self.unpriced += i64::from(row.charge.cost_usd.is_none() && (r.input > 0 || r.output > 0));
        let timed = !r.failed() && r.ttft_ms > 0;
        let decode = row.decode.as_ref().filter(|_| timed);
        for (k, v) in [
            ("cache_write_1h", r.cache_write_1h),
            ("ttft_ms", if timed { r.ttft_ms } else { 0 }),
            ("timed", i64::from(timed)),
            (
                "loops",
                i64::from(!r.handed_on && r.failed() && r.err_type == "reply_loop"),
            ),
            ("cache_unknown_calls", i64::from(r.cache_unknown)),
            (
                "cache_unknown",
                if r.cache_unknown {
                    r.input + r.cache_read + r.cache_write
                } else {
                    0
                },
            ),
            (
                "retried",
                i64::from(!r.handed_on && !r.failed() && r.tries > 1),
            ),
            ("swaps", i64::from(swapped)),
            ("up_bytes", r.up_bytes),
            ("down_bytes", r.down_bytes),
            ("decode_ms", decode.map_or(0, |d| d.ms)),
            ("decode_out", decode.map_or(0, |d| d.tokens)),
            ("decode_n", i64::from(decode.is_some())),
        ] {
            if v != 0 {
                *self.extra.entry(k).or_default() += v
            }
        }
    }
    fn tokens(&self) -> i64 {
        self.input + self.output + self.read + self.write
    }
    fn value(&self) -> Value {
        let mut v = json!({"calls":self.calls,"errors":self.errors,"input":self.input,"output":self.output,"cache_read":self.read,"cache_write":self.write,"reasoning":self.reasoning,"cost":self.cost,"unpriced":self.unpriced});
        for (k, n) in &self.extra {
            v[*k] = json!(n)
        }
        v
    }
}
type Shares = Map<&'static str, Map<String, Sum>>;
#[derive(Default)]
struct Group {
    sum: Sum,
    rows: usize,
    first: String,
    last: String,
    providers: Set<String>,
    models: Set<String>,
    agents: Set<String>,
}
impl Group {
    fn add(&mut self, row: &Row, swapped: bool) {
        let r = &row.record;
        if self.rows == 0 {
            self.last.clone_from(&r.time)
        }
        self.first.clone_from(&r.time);
        self.rows += 1;
        self.sum.add(row, swapped);
        self.providers.insert(r.provider.clone());
        self.models.insert(r.model.clone());
        self.agents.insert(r.agent.clone());
    }
    fn value(&self, id: &str) -> Value {
        let mut v = self.sum.value();
        v["id"] = json!(id);
        v["rows"] = json!(self.rows);
        v["first"] = json!(self.first);
        v["last"] = json!(self.last);
        v["agents"] = json!(self.agents);
        v["models"] = json!(self.models);
        v["providers"] = json!(self.providers);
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
    chart: Shares,
    accounts: Map<String, Set<String>>,
    names: Map<String, String>,
    purposes: Set<String>,
    groups: Map<String, Group>,
    points: Map<String, Sum>,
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
    }
    if call.held().is_some() && !r.error.is_empty() {
        v["err"] = json!("request failed")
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
fn split(by: &mut Shares, row: &Row, agent: &str, swapped: bool) {
    let r = &row.record;
    if r.is_rejected() {
        return;
    }
    let model_at = format!("{}/{}", r.provider, r.model);
    for (key, id) in [
        ("provider", r.provider.as_str()),
        ("model", &r.model),
        ("modelAt", &model_at),
        ("agent", agent),
        ("callerKey", or_none(&r.caller_key_id)),
    ] {
        by.entry(key)
            .or_default()
            .entry(id.into())
            .or_default()
            .add(row, swapped);
    }
}
impl Report {
    pub fn add(&mut self, row: Row, q: &Query<'_>, data: &Data<'_>) -> Result<(), Error> {
        let r = &row.record;
        let agent = data.names.agent(&r.agent);
        let swapped = r.swapped(data.names);
        if !q.matches(r, agent, swapped) {
            return Ok(());
        }
        let via = match r.source.as_str() {
            "reported" => "reported",
            "log" => "direct",
            _ => "through",
        };
        let at: Timestamp = r.time.parse().map_err(|_| Error::Invalid("usage time"))?;
        let local = data.time.zone.to_datetime(at);
        let day = local.date().to_string();
        let selected = q.day.is_empty() || q.day == day;
        if selected {
            self.via.entry(via).or_default().add(&row, swapped)
        }
        if !q.via.is_empty() && (q.via != via || r.is_rejected() || r.source == "probe") {
            return Ok(());
        }
        let part = if q.period == "today" {
            format!("{day}T{:02}:00:00", local.hour())
        } else {
            day
        };
        self.points.entry(part).or_default().add(&row, swapped);
        let name = data
            .keys
            .iter()
            .find(|(id, _)| id == &r.caller_key_id)
            .map_or(&r.caller_key_name, |(_, n)| n);
        if !r.caller_key_id.is_empty() {
            self.names.insert(r.caller_key_id.clone(), name.clone());
        }
        if !q.day.is_empty() {
            split(&mut self.chart, &row, agent, swapped)
        }
        if !selected {
            return Ok(());
        }
        split(&mut self.by, &row, agent, swapped);
        self.sum.add(&row, swapped);
        self.purposes.insert(purpose(&r.kind));
        // OwnPage keeps only accounts that occur on this page of detail rows.
        let detail =
            q.group.is_empty() && !q.summary && self.total >= q.offset && self.rows.len() < q.limit;
        if !r.account().is_empty() && (q.call.held().is_none() || detail) {
            self.accounts
                .entry(r.account().into())
                .or_default()
                .insert(r.provider.clone());
        }
        let group = match q.group.as_str() {
            "agent" => agent,
            "model" => {
                if r.requested.is_empty() {
                    &r.model
                } else {
                    &r.requested
                }
            }
            "session" => &r.session,
            _ => "",
        };
        if !q.group.is_empty() {
            self.groups
                .entry(or_none(group).into())
                .or_default()
                .add(&row, swapped);
        } else if detail {
            self.rows.push(record(&row, swapped, name, q.call))
        }
        self.total += 1;
        Ok(())
    }
    fn shares(&self, by: &Shares, key: &str) -> Vec<Value> {
        let mut list: Vec<_> = by.get(key).into_iter().flatten().collect();
        list.sort_by_key(|(id, t)| {
            (
                std::cmp::Reverse(t.tokens()),
                std::cmp::Reverse(t.calls),
                *id,
            )
        });
        list.into_iter()
            .map(|(id, t)| {
                let mut v = t.value();
                v["id"] = json!(id);
                let name = match key {
                    "callerKey" if id == "none" => "No gateway key",
                    "callerKey" => self.names.get(id).unwrap_or(id),
                    _ => id,
                };
                v["name"] = json!(name);
                v["icon"] = json!("generic");
                v
            })
            .collect()
    }
    fn breakdown(&self, by: &Shares) -> Value {
        let mut out = json!({});
        for k in ["provider", "agent", "model", "modelAt", "callerKey"] {
            out[k] = Value::Array(self.shares(by, k))
        }
        out
    }
    fn base(&self, q: &Query<'_>, data: &Data<'_>) -> Value {
        let mut out = self.sum.value();
        out["period"] = json!(q.period);
        let mut keys = self.shares(&self.by, "callerKey");
        keys.retain(|v| v["id"] != "none");
        for v in &mut keys {
            v["callerKeyId"] = v["id"].clone();
            v["callerKeyName"] = v["name"].clone()
        }
        keys.sort_by_key(|v| {
            data.keys
                .iter()
                .position(|(id, _)| v["id"] == *id)
                .unwrap_or(usize::MAX)
        });
        out["callerKeys"] = Value::Array(keys);
        out["bucket"] = json!(if q.period == "today" { "hour" } else { "day" });
        out["series"] = Value::Array(
            self.points
                .iter()
                .map(|(k, t)| {
                    let mut v = t.value();
                    v["label"] = json!(k);
                    v["by"] = json!({});
                    let stamp = if k.len() == 10 {
                        format!("{k}T00:00:00")
                    } else {
                        k.clone()
                    };
                    v["time"] = json!(
                        stamp
                            .parse()
                            .ok()
                            .and_then(|dt| data.time.zone.to_timestamp(dt).ok())
                            .map(|at| at.to_string())
                    );
                    v
                })
                .collect(),
        );
        out["accounts"] = Value::Array(
            self.accounts
                .iter()
                .map(|(id, p)| json!({"id":id,"providers":p}))
                .collect(),
        );
        out
    }
    pub fn page(self, q: &Query<'_>, data: &Data<'_>) -> Value {
        let mut out = self.base(q, data);
        out["by"] = self.breakdown(&self.by);
        if !q.day.is_empty() {
            out["day"] = json!(q.day);
            out["chartBy"] = self.breakdown(&self.chart)
        }
        for key in ["through", "direct", "reported"] {
            out[key] = self.via.get(key).unwrap_or(&Sum::default()).value()
        }
        for key in ["provider", "agent"] {
            out[format!("{key}s")] = Value::Array(
                self.by
                    .get(key)
                    .into_iter()
                    .flat_map(|m| m.keys())
                    .map(|id| named(id))
                    .collect(),
            )
        }
        if !q.group.is_empty() {
            out["groupCount"] = json!(self.groups.len());
            let mut groups: Vec<_> = self.groups.iter().collect();
            groups.sort_by_key(|(_, g)| std::cmp::Reverse(&g.last));
            out["groups"] = Value::Array(
                groups
                    .into_iter()
                    .skip(q.offset)
                    .take(q.limit)
                    .map(|(id, g)| g.value(id))
                    .collect(),
            );
        }
        out["total"] = json!(self.total);
        out["offset"] = json!(q.offset.min(self.total));
        out["rows"] = Value::Array(self.rows);
        out["purposes"] = json!(self.purposes);
        out
    }
    pub fn summary(self, q: &Query<'_>, data: &Data<'_>, local: bool) -> Value {
        let mut out = self.base(q, data);
        out["agents"] = Value::Array(self.shares(&self.by, "agent"));
        out["models"] = Value::Array(self.shares(&self.by, "model"));
        out["since"] = json!(
            q.filter
                .from
                .map(|t| t.to_string())
                .unwrap_or_else(|| "0001-01-01T00:00:00Z".into())
        );
        out["path"] = json!(if local { data.path } else { "" });
        out
    }
}

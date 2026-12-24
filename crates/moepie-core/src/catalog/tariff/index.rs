//! Lookup indexes over models.dev costs, using only the ledger's tariff types.
use super::super::{
    Metadata,
    facts::{bare, unmarked, unprofiled},
    levels::MAKERS,
};
use crate::pricing::{Peak, Price, Rates, Tier};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

pub(super) fn decode(raw: &str, id: &str, user: bool) -> Option<Price> {
    let v: Value = serde_json::from_str(raw).ok()?;
    if !v.is_object() {
        return None;
    }
    let rates = |v: &Value, base: Rates, strict: bool| {
        let number = |k: &str, default: f64| {
            if v[k].is_null() && (!strict || k == "cache_write_1h") {
                Some(default)
            } else {
                v[k].as_f64().filter(|&x| x >= 0. && x.is_finite())
            }
        };
        Some(Rates {
            input: number("input", base.input)?,
            output: number("output", base.output)?,
            cache_read: number("cache_read", base.cache_read)?,
            cache_write: number("cache_write", base.cache_write)?,
            cache_write_1h: number("cache_write_1h", 0.)?,
        })
    };
    let base = rates(&v, Rates::default(), user)?;
    let mut tiers = Vec::new();
    if !v["tiers"].is_null() {
        for t in v["tiers"].as_array()? {
            let above = if !user && !t["tier"].is_null() {
                if !matches!(t["tier"]["type"].as_str(), None | Some("" | "context")) {
                    continue;
                }
                t["tier"]["size"].as_i64().unwrap_or_default()
            } else {
                t["above"].as_i64().unwrap_or_default()
            };
            if user && (above <= 0 || tiers.last().is_some_and(|p: &Tier| p.above >= above)) {
                return None;
            }
            if above > 0 {
                tiers.push(Tier {
                    above,
                    rates: rates(t, if user { Rates::default() } else { base }, false)?,
                });
            }
        }
        tiers.sort_by_key(|t| t.above);
    }
    let peak = match v["peak"].as_str() {
        Some("deepseek") => Peak::DeepSeek,
        Some("weekdays") => Peak::Weekdays,
        _ => Peak::None,
    };
    let mut price = Price { base, tiers, peak };
    price.one_hour_for(id);
    Some(price)
}
#[derive(Default)]
struct Vendor {
    exact: HashMap<String, usize>,
    bare: HashMap<String, usize>,
    dashed: HashMap<String, usize>,
    canonical: HashMap<String, Option<usize>>,
    normalized: HashMap<String, Option<usize>>,
}
#[derive(Default)]
struct Owners {
    makers: BTreeSet<String>,
    vendors: BTreeSet<String>,
}
#[derive(Default)]
pub(super) struct Index {
    vendors: HashMap<String, Vendor>,
    prices: Vec<Price>,
    owners: HashMap<String, Owners>,
    makers: Vec<String>,
}
pub(super) fn membership(c: &str) -> bool {
    matches!(
        c,
        "kimi-code-plan-global"
            | "kimi-code-plan-cn"
            | "xiaomi-token-plan-cn"
            | "xiaomi-token-plan-sgp"
            | "xiaomi-token-plan-ams"
    )
}
fn owns(pid: &str, maker: &str) -> bool {
    !pid.contains("-plan")
        && (pid == maker || pid.strip_prefix(maker).is_some_and(|s| s.starts_with('-')))
}
impl Index {
    pub fn build(db: &Metadata) -> Self {
        let mut index = Self {
            makers: MAKERS.iter().filter(|c| !membership(c)).cloned().collect(),
            ..Self::default()
        };
        for (pid, v) in &db.vendors {
            let mut vendor = Vendor::default();
            // Iteration is lexical. A bare alias always keeps its first owner.
            for (id, r) in &v.models {
                let Some(price) = r.cost.as_ref().and_then(|raw| decode(raw.get(), id, false))
                else {
                    continue;
                };
                let i = index.prices.len();
                let free = price == Price::default();
                index.prices.push(price);
                let b = bare(id);
                vendor.exact.insert(id.clone(), i);
                vendor.bare.entry(b.clone()).or_insert(i);
                vendor.dashed.entry(b.replace('.', "-")).or_insert(i);
                let Some((maker, _)) = r.canonical.split_once('/') else {
                    continue;
                };
                if free {
                    continue;
                }
                let maker = maker.to_lowercase();
                let c = bare(&r.canonical);
                if maker.eq_ignore_ascii_case(pid) {
                    for (map, k) in [
                        (&mut vendor.canonical, c.clone()),
                        (&mut vendor.normalized, c.replace('.', "-")),
                    ] {
                        let old = map.entry(k).or_insert(Some(i));
                        if old.is_some_and(|j| index.prices[j] != index.prices[i]) {
                            *old = None;
                        }
                    }
                }
                if owns(pid, &maker) {
                    for key in [
                        b.clone(),
                        b.replace('.', "-"),
                        c.clone(),
                        c.replace('.', "-"),
                    ] {
                        let owners = index.owners.entry(key).or_default();
                        owners.makers.insert(maker.clone());
                        owners.vendors.insert(pid.clone());
                    }
                }
            }
            index.vendors.insert(pid.clone(), vendor);
        }
        index
    }
    pub fn by(&self, db: &Metadata, providers: &[String], id: &str) -> Option<Price> {
        if providers.is_empty() {
            return None;
        }
        let find = |field: &dyn Fn(&Vendor) -> Option<usize>| {
            providers
                .iter()
                .filter_map(|pid| self.vendors.get(pid))
                .find_map(field)
                .map(|i| self.prices[i].clone())
        };
        if let Some(p) = find(&|v| v.exact.get(id).copied()) {
            return Some(p);
        }
        let raw = bare(id);
        let mut b = unprofiled(&raw);
        for _ in 0..32 {
            for want in [b, b.split('(').next()?, b.split(':').next()?] {
                if let Some(p) = find(&|v| v.bare.get(want).copied()) {
                    return Some(p);
                }
            }
            let dashed = b.replace('.', "-");
            if let Some(p) = find(&|v| v.dashed.get(&dashed).copied())
                .or_else(|| find(&|v| v.canonical.get(b).copied().flatten()))
                .or_else(|| find(&|v| v.normalized.get(&dashed).copied().flatten()))
            {
                return Some(p);
            }
            let next = db
                .renamed(b, true)
                .map(|(s, _)| s)
                .unwrap_or_else(|| unmarked(b).0);
            if next == b || db.known(b) {
                break;
            }
            // Removing a relay prefix can expose a Bedrock region.
            b = unprofiled(next);
        }
        None
    }
    pub fn maker(&self, db: &Metadata, id: &str) -> Option<Price> {
        let raw = bare(id);
        let b = unprofiled(&raw);
        if let Some(own) = self
            .owners
            .get(b)
            .or_else(|| self.owners.get(&b.replace('.', "-")))
        {
            for pid in self
                .makers
                .iter()
                .filter(|pid| own.makers.iter().any(|m| owns(pid, m)))
                .chain(&own.vendors)
            {
                if let Some(pr) = self.by(db, std::slice::from_ref(pid), id) {
                    return Some(pr);
                }
            }
        }
        self.by(db, &self.makers, id)
    }
}

//! Ledger adapter. Construct once per configuration and metadata generation.
//! Provider credentials and mutable settings never enter the lookup table.
mod index;
use super::{Discovery, Metadata, Preferences, Snapshot, facts::bare, levels::catalogs};
use crate::{
    pricing::{Peak, Price, PriceLookup, Rates, Tier, effort_family},
    providers::{ProviderSet, ProviderSettings},
};
use index::{Index, decode, membership};
use jiff::{Timestamp, tz::TimeZone};
use moepie_protocol::vendor::Vendor;
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Default, Deserialize)]
#[serde(default)]
struct Window {
    days: Vec<i8>,
    start: String,
    end: String,
    rate: f64,
}
fn clock(s: &str) -> Option<i16> {
    let (h, m) = s.trim().split_once(':')?;
    if h.len() > 2 || m.len() != 2 || !h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h = h.parse::<i16>().ok()?;
    let m = m.parse::<i16>().ok()?;
    (m < 60 && h * 60 + m <= 1440).then_some(h * 60 + m)
}
impl Window {
    fn rate(&self, mut day: i8, minute: i16) -> Option<f64> {
        let (start, end) = (clock(&self.start)?, clock(&self.end)?);
        let in_range = if start <= end {
            (start..end).contains(&minute)
        } else {
            if minute < end {
                day = (day + 6) % 7;
            }
            minute >= start || minute < end
        };
        (in_range && (self.days.is_empty() || self.days.contains(&day))).then_some(self.rate)
    }
}
#[derive(Default)]
struct Provider {
    catalogs: Vec<String>,
    rate: f64,
    windows: Vec<Window>,
    remote: bool,
    kimi: bool,
    account: String,
    plan: String,
    kilo: bool,
    cline: bool,
    deepseek: bool,
    command: bool,
    go: bool,
}
impl Provider {
    fn build(p: &ProviderSettings, db: &Metadata) -> Self {
        let mut cats = catalogs(&Discovery::read(p).unwrap_or_default().catalog);
        let ep = &p.endpoints;
        let urls: Vec<_> = [&ep.chat, &ep.responses, &ep.anthropic]
            .into_iter()
            .flatten()
            .filter_map(|s| url::Url::parse(s).ok())
            .filter(|u| u.scheme() != "plugin")
            .map(|u| (u.host_str().map(Vendor::from_host).unwrap_or_default(), u))
            .collect();
        if cats.is_empty() && !p.account_only {
            let mut found = HashSet::new();
            for s in [&ep.chat, &ep.responses, &ep.anthropic, &ep.gemini]
                .into_iter()
                .flatten()
            {
                found.extend(db.at_endpoint(s));
            }
            if let Some(s) = &ep.anthropic {
                found.extend(db.at_endpoint(&format!("{s}/v1")));
            }
            if found.len() == 1
                && let Some(&id) = found.iter().next()
                && !id.contains("-plan")
            {
                cats.push(id.into());
            }
        }
        let id = p.preset.as_deref().unwrap_or(&p.id);
        let has = |vendor| urls.iter().any(|(v, _)| *v == vendor);
        let account = |field: &str| {
            p.accounts
                .get(field)
                .and_then(|r| serde_json::from_str::<String>(r.get()).ok())
                .unwrap_or_default()
        };
        Self {
            remote: p.is_remote(),
            kimi: cats
                .iter()
                .any(|s| matches!(&**s, "kimi-code-plan-global" | "kimi-code-plan-cn")),
            catalogs: cats.into_iter().filter(|c| !membership(c)).collect(),
            rate: p
                .billing
                .get("priceRate")
                .and_then(|r| serde_json::from_str(r.get()).ok())
                .unwrap_or_default(),
            windows: p
                .billing
                .get("rateWindows")
                .and_then(|r| serde_json::from_str(r.get()).ok())
                .unwrap_or_default(),
            account: if p.account_only {
                let agent = account("agent");
                if agent.is_empty() {
                    p.id.clone()
                } else {
                    agent
                }
            } else {
                String::new()
            },
            plan: account("plan"),
            kilo: id == "kilo" || has(Vendor::Kilo),
            cline: id == "clinepass" || has(Vendor::Cline),
            deepseek: if urls.is_empty() {
                id == "deepseek"
            } else {
                has(Vendor::DeepSeek)
            },
            command: if urls.is_empty() {
                matches!(id, "commandcode" | "commandcode-plan")
            } else {
                has(Vendor::CommandCode)
            },
            go: if urls.is_empty() {
                id == "opencode-go"
            } else {
                urls.iter().any(|(vendor, u)| {
                    let mut segments = u.path().trim_matches('/').split('/');
                    *vendor == Vendor::OpenCode
                        && matches!(segments.next(), Some("inference" | "zen"))
                        && segments.next() == Some("go")
                })
            },
        }
    }
    fn peak(&self, model: &str) -> Peak {
        if self.deepseek {
            return Peak::DeepSeek;
        }
        let b = bare(model.trim());
        if (self.command || self.go)
            && matches!(b.as_str(), "deepseek-v4.1-flash" | "deepseek-v4-pro")
            || self.command
                && matches!(
                    b.as_str(),
                    "deepseek-v4.1-flash-fast"
                        | "deepseek-v4-flash"
                        | "deepseek-v4-flash-vision-exp"
                )
        {
            Peak::Weekdays
        } else {
            Peak::None
        }
    }
}
/// Time-zone rules are captured at construction, including DST transitions.
pub struct PriceBook {
    db: Arc<Metadata>,
    index: Index,
    zone: TimeZone,
    providers: HashMap<String, Provider>,
    history: HashMap<String, String>,
    overrides: HashMap<String, Price>,
    aliases: HashMap<String, String>,
    same: HashMap<String, String>,
    listed: HashMap<String, Price>,
    free: HashSet<String>,
    count_free: HashSet<String>,
}
impl PriceBook {
    /// Template ranking uses maker prices first, without time-of-day discounts.
    pub(crate) fn for_templates(mut self) -> Self {
        for provider in self.providers.values_mut() {
            provider.windows.clear();
        }
        self
    }
    pub(crate) fn template_rate(&self, provider: &str, model: &str) -> (f64, bool) {
        if let Some(price) = self.index.maker(&self.db, model) {
            return (price.base.output, true);
        }
        let rate = self.price(provider, model, Timestamp::UNIX_EPOCH);
        (rate.map_or(0., |p| p.base.output), false)
    }
    pub fn new(
        db: Arc<Metadata>,
        set: &ProviderSet,
        prefs: &Preferences,
        snapshot: &Snapshot,
        zone: TimeZone,
    ) -> Self {
        let index = Index::build(&db);
        let mut book = Self {
            db,
            index,
            zone,
            providers: HashMap::new(),
            history: HashMap::new(),
            overrides: HashMap::new(),
            aliases: prefs.model_ids.clone().into_iter().collect(),
            same: prefs.model_same_as.clone().into_iter().collect(),
            listed: HashMap::new(),
            free: HashSet::new(),
            count_free: HashSet::new(),
        };
        for p in &set.providers {
            if let Some(names) = p
                .history
                .get("was")
                .and_then(|r| serde_json::from_str::<Vec<String>>(r.get()).ok())
            {
                for name in names {
                    book.history.entry(name).or_insert_with(|| p.id.clone());
                }
            }
            let provider = Provider::build(p, &book.db);
            if p.billing
                .get("countFree")
                .is_some_and(|v| v.get() == "true")
            {
                book.count_free.insert(p.id.clone());
            }
            if let Some(list) = snapshot.listing(&p.id) {
                for e in list.available.iter().chain(&list.media) {
                    if e.model.free {
                        book.free
                            .insert(format!("{}/{}", p.id, e.model.id.to_lowercase()));
                        if provider.cline || provider.kilo || p.account_only {
                            book.listed
                                .insert(format!("{}/{}", p.id, e.original), Price::default());
                        }
                    } else if (p.account_only || p.is_remote())
                        && let Some(price) = e
                            .model
                            .cost
                            .as_ref()
                            .and_then(|r| decode(r.get(), &e.original, false))
                    {
                        book.listed
                            .insert(format!("{}/{}", p.id, e.original), price);
                    }
                }
            }
            book.providers.insert(p.id.clone(), provider);
        }
        for (key, v) in &prefs.model_prices {
            if let Some(pr) = decode(v.get(), "", true) {
                book.overrides.insert(key.clone(), pr);
            }
        }
        book
    }
    /// Provider.PriceAt includes the current offering's free flag. Historical
    /// usage instead calls PriceLookup::price (EffectivePriceAt), even when
    /// today's offering includes extra free models from a different catalog.
    pub fn offered_price(&self, provider: &str, model: &str, at: Timestamp) -> Option<Price> {
        let id = format!("{provider}/{model}");
        if self.count_free.contains(provider)
            || self
                .free
                .contains(&format!("{provider}/{}", model.to_lowercase()))
            || self
                .providers
                .get(provider)
                .and_then(|p| {
                    self.aliases
                        .get(&id)
                        .and_then(|m| self.list(provider, p, m))
                        .or_else(|| self.list(provider, p, model))
                })
                .is_some_and(|p| {
                    p.base.input == 0.
                        && p.base.output == 0.
                        && p.base.cache_read == 0.
                        && p.base.cache_write == 0.
                })
        {
            return Some(Price::default());
        }
        self.price(provider, model, at)
    }
    fn maker(&self, id: &str) -> Option<Price> {
        names(id)
            .iter()
            .find_map(|m| self.index.maker(&self.db, m))
            .or_else(|| {
                let m = id.to_lowercase();
                if !m.contains("claude-mythos-") {
                    return None;
                }
                let new = m.replacen("claude-mythos-", "claude-fable-", 1);
                names(&new)
                    .iter()
                    .find_map(|s| self.index.maker(&self.db, s))
            })
    }
    fn list(&self, pid: &str, p: &Provider, id: &str) -> Option<Price> {
        let key = format!("{pid}/{id}");
        let listed = self.listed.get(&key);
        if p.remote && listed.is_some() {
            return listed.cloned();
        }
        if listed == Some(&Price::default())
            || p.kilo && (id.ends_with(":free") || id == "kilo-auto/free")
            || p.cline && id.starts_with("cline-free/")
            || pid == "codex"
                && id.eq_ignore_ascii_case("codex-auto-review")
                && !p.plan.eq_ignore_ascii_case("free")
        {
            return Some(Price::default());
        }
        let lower = id.trim().to_lowercase();
        if let Some((base, factor)) = fast(&p.account, &lower) {
            if p.account == "cursor" {
                let rates = |input, cache_read, output| Rates {
                    input,
                    cache_read,
                    output,
                    ..Rates::default()
                };
                return Some(Price {
                    base: rates(4., 1., 12.),
                    tiers: vec![Tier {
                        above: 256000,
                        rates: rates(6., 1.5, 18.),
                    }],
                    ..Price::default()
                });
            }
            return self
                .index
                .by(&self.db, &p.catalogs, base)
                .or_else(|| self.maker(base))
                .map(|pr| pr.scaled(factor));
        }
        let mut all = names(id);
        if p.kimi
            && let Some(api) = match lower.as_str() {
                "k3" | "k3-256k" => Some("kimi-k3"),
                "k3.1-pro" => Some("kimi-k3.1-pro"),
                "k3.1-pro-highspeed" => Some("kimi-k3.1-pro-highspeed"),
                "kimi-for-coding-highspeed" => Some("kimi-k2.7-code-highspeed"),
                _ => None,
            }
        {
            all.push(api.into());
        }
        for m in all {
            if let Some(pr) = self
                .index
                .by(&self.db, &p.catalogs, &m)
                .or_else(|| self.index.maker(&self.db, &m))
            {
                return Some(pr);
            }
        }
        if pid == "commandcode-plan"
            && let Some(pr) = self.index.by(&self.db, &["commandcode".into()], id)
        {
            return Some(pr);
        }
        listed.cloned()
    }
}
impl Preferences {
    /// Use the same validation as the price book before accepting an override.
    pub fn set_price(
        &mut self,
        key: &str,
        price: Option<serde_json::Value>,
    ) -> Result<(), &'static str> {
        let bad = "Invalid model price or tier threshold";
        if let Some(price) = price {
            let raw = serde_json::value::to_raw_value(&price).map_err(|_| bad)?;
            if key == "*/*" || decode(raw.get(), "", true).is_none() {
                return Err(bad);
            }
            self.model_prices.insert(key.into(), raw);
        } else {
            self.model_prices.remove(key).ok_or("No price to reset")?;
        }
        Ok(())
    }
}

impl PriceLookup for PriceBook {
    fn api_price(&self, provider: &str, model: &str, _: Timestamp) -> Option<Price> {
        let priced = |p: &Price| p.base.input + p.base.output > 0.;
        let id = if self.providers.contains_key(provider) {
            provider
        } else {
            self.history.get(provider).map_or(provider, String::as_str)
        };
        self.maker(model)
            .filter(priced)
            .or_else(|| self.list(id, self.providers.get(id)?, model).filter(priced))
            .or_else(|| {
                self.maker(self.same.get(&format!("{id}/{model}"))?.trim())
                    .filter(priced)
            })
    }

    fn price(&self, provider: &str, model: &str, at: Timestamp) -> Option<Price> {
        let pid = if self.providers.contains_key(provider) {
            provider
        } else {
            self.history.get(provider).map_or(provider, String::as_str)
        };
        let fallback = Provider {
            deepseek: pid == "deepseek",
            command: matches!(pid, "commandcode" | "commandcode-plan"),
            go: pid == "opencode-go",
            ..Default::default()
        };
        let p = self.providers.get(pid).unwrap_or(&fallback);
        let key = format!("{pid}/{model}");
        let custom = self
            .overrides
            .get(&key)
            .or_else(|| self.overrides.get(&format!("{pid}/*")))
            .or_else(|| {
                self.overrides
                    .get(&format!("*/{}", model.trim().to_lowercase()))
            });
        let mut price = if let Some(pr) = custom {
            let mut pr = pr.clone();
            pr.one_hour_for(model);
            pr.peak = p.peak(model);
            pr
        } else {
            let value = self
                .aliases
                .get(&key)
                .filter(|s| s.as_str() != model)
                .and_then(|s| self.list(pid, p, s.trim()))
                .or_else(|| self.list(pid, p, model))
                .or_else(|| self.maker(model));
            let mut pr = if let Some(mut pr) = value {
                let peak = p.peak(model);
                if peak != Peak::None {
                    pr.peak = peak;
                }
                pr
            } else {
                self.maker(self.same.get(&key)?.trim())?
            };
            if p.rate > 0. {
                pr = pr.scaled(p.rate);
            }
            pr
        };
        if !p.windows.is_empty() {
            let time = self.zone.to_datetime(at);
            let day = time.weekday().to_sunday_zero_offset();
            let min = i16::from(time.hour()) * 60 + i16::from(time.minute());
            if let Some(factor) = p
                .windows
                .iter()
                .find_map(|w| w.rate(day, min))
                .filter(|&n| n > 0. && n != 1.)
            {
                price = price.scaled(factor);
            }
        }
        Some(price)
    }
}
/// OpenRouter's strings use USD per token and omit missing cache rates.
/// Shift the decimal point in the shortest representation to avoid an extra
/// floating point division and the resulting rounding noise.
pub fn openrouter_pricing(pr: &Price) -> std::collections::BTreeMap<&'static str, String> {
    fn token(x: f64) -> String {
        let digits = x.max(0.).to_string();
        let (integer, fraction) = digits.split_once('.').unwrap_or((&digits, ""));
        let padded = format!("{integer:0>7}");
        let (whole, dec) = padded.split_at(padded.len() - 6);
        let result = format!("{whole}.{dec}{fraction}");
        result
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
    let r = pr.base;
    let mut v = std::collections::BTreeMap::from([
        ("prompt", token(r.input)),
        ("completion", token(r.output)),
    ]);
    if r.cache_read > 0. {
        v.insert("input_cache_read", token(r.cache_read));
    }
    if r.cache_write > 0. {
        v.insert("input_cache_write", token(r.cache_write));
    }
    v
}
fn fast<'a>(agent: &str, m: &'a str) -> Option<(&'a str, f64)> {
    let head = if let Some((head, suffix)) = m.split_once('@') {
        let digits = suffix.strip_suffix('k').unwrap_or(suffix);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        head
    } else {
        m
    };
    match agent {
        "factory" => {
            let base = m.strip_suffix("-fast")?;
            Some((
                base,
                match base {
                    "claude-opus-5-5" | "claude-opus-5" | "claude-opus-4-8" | "gpt-5.4"
                    | "gpt-5.3-codex" => 2.,
                    "gpt-5.5" => 2.5,
                    _ => return None,
                },
            ))
        }
        "grok" => {
            let base = head.strip_suffix("-build-fast")?;
            base.strip_prefix("grok-")?
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'.')
                .then_some((base, 2.))
        }
        "cursor" => {
            let base = head.rsplit('/').next()?.strip_suffix("-fast")?;
            (effort_family(base).unwrap_or(base) == "grok-4.7").then_some((base, 1.))
        }
        _ => None,
    }
}
fn names(id: &str) -> Vec<String> {
    let mut out = vec![id.to_owned()];
    let m = id.trim().to_lowercase();
    if id == "codex-auto-review" {
        out.push("gpt-5.6-luna".into());
    }
    if let Some((base, mark)) = m.split_once('@')
        && !mark.is_empty()
    {
        let digits = mark
            .strip_suffix(['k', 'm'])
            .or_else(|| base.contains("grok-").then_some(mark));
        if digits.is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) {
            out.push(base.into());
        }
    }
    let effort = |s: &str| {
        effort_family(s)
            .filter(|b| {
                b.rsplit('/')
                    .next()
                    .is_some_and(|s| s.bytes().any(|n| n.is_ascii_digit()))
            })
            .map(str::to_owned)
    };
    if let Some(base) = effort(&m) {
        out.push(base);
    }
    let last = m.rsplit('/').next().unwrap_or_default();
    if last.starts_with("gemini-") {
        for suffix in ["-trial", "-tiered"] {
            if let Some(s) = m.strip_suffix(suffix) {
                out.push(s.into());
                if let Some(b) = effort(s) {
                    out.push(b);
                }
            } else if let Some(base) = effort(&m)
                && let Some(b) = base.strip_suffix(suffix)
            {
                out.push(format!("{b}{}", &m[base.len()..]));
                out.push(b.into());
            }
        }
        let alias = match effort_family(last).unwrap_or(last) {
            "gemini-pro-orchestrator" | "gemini-pro-orchestrator-carbon" => "gemini-4-carbon",
            "gemini-pro-orchestrator-argon" | "gemini-pro-orchestrator-g1-pro" => "gemini-4-argon",
            "gemini-pro-orchestrator-neon" => "gemini-4-neon",
            "gemini-flash-worker-agy" => "gemini-4-hydrogen",
            _ => "",
        };
        if !alias.is_empty() {
            out.push(alias.into());
        }
    }
    out
}

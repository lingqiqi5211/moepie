//! A single pinned generation supplies grants, rows and prices. Login data is
//! the same credential-free projection used by the scheduler.
use super::{Call, models, unavailable};
use crate::{
    live::Generation,
    plan::{Account, Readings},
};
use axum::{
    Json,
    response::{IntoResponse, Response},
};
use moepie_core::{
    access::Identity,
    catalog::{Discovery, Entry, Kind, tariff::openrouter_pricing},
    clock::Timestamp,
    providers::{ProviderKey, ProviderSettings},
};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Default)]
struct Grant<'a> {
    denied: bool,
    direct: bool,
    models: Vec<(&'a str, &'a str)>,
}

/// Provider visibility comes from the published catalog. A named group may
/// grant an account without granting its member's direct model ID.
pub(crate) struct Scope<'a> {
    who: Option<&'a Identity>,
    grants: HashMap<&'a str, Grant<'a>>,
}
impl<'a> Scope<'a> {
    pub(crate) fn new(g: &'a Generation, who: Option<&'a Identity>) -> Self {
        let mut scope = Self {
            who,
            grants: HashMap::new(),
        };
        let Some(w) = who else { return scope };
        // The key catalog omits subscriptions. Only add signed-in models
        // published directly by the routing directory, never its hidden index.
        let subscriptions = g.groups.catalog_of("").filter_map(|row| {
            (row.group.is_none() && g.catalog.lookup(&row.entry.id).is_none()).then_some(row.entry)
        });
        for e in g
            .catalog
            .models()
            .iter()
            .map(AsRef::as_ref)
            .chain(subscriptions)
        {
            let grant = scope.grants.entry(&e.provider).or_default();
            grant.direct = true;
            if w.allows_model(&g.groups, &e.provider, &e.model.id) {
                grant.models.push((&e.model.id, &e.original));
            } else {
                grant.denied = true;
            }
        }
        for e in g.groups.entries() {
            if let Some((group, members)) = g.groups.find(&e.entry.id)
                && w.allows_group(&g.groups, group, members)
            {
                for m in members {
                    let original = g.groups.lookup(&m.id).map_or(&m.model, |e| &e.original);
                    scope
                        .grants
                        .entry(&m.provider)
                        .or_default()
                        .models
                        .push((&m.model, original));
                }
            }
        }
        scope
    }
    // A failed source has no rows to check. Use only the caller's grants,
    // never the existence of an individual login, to decide whether to report it.
    fn includes_source(&self, g: &Generation, p: &ProviderSettings) -> bool {
        let Some(w) = self.who else { return true };
        let provider = &p.id;
        let account = w.allows_account(provider, "")
            || w.accounts
                .iter()
                .filter_map(|s| s.split_once('/'))
                .any(|(name, id)| {
                    name.to_lowercase() == provider.to_lowercase() && w.allows_account(provider, id)
                });
        if !w.quotas || !account {
            return false;
        }
        if let Some(grant) = self.grants.get(provider.as_str()) {
            return !grant.models.is_empty();
        }
        // At cold start the failed source cannot publish a signed-in model.
        // This check may report a failure, never grant a row or a pin hint.
        p.account_only
            && p.enabled
            && !(p.decide.is_some() && p.endpoints == Default::default())
            && Discovery::read(p).is_ok_and(|d| !d.unlisted)
            && g.catalog.listing(provider).is_some_and(|list| {
                list.exposed.iter().any(|e| {
                    e.model.kind != Kind::Decision
                        && !g.groups.model_disabled(provider, &e.model.id)
                        && w.allows_model(&g.groups, provider, &e.model.id)
                })
            })
    }
    pub(crate) fn tells(&self, provider: &str, item: Item<'_>) -> bool {
        let Some(w) = self.who else { return true };
        w.quotas
            && w.allows_account(provider, item.id())
            && self.grants.get(provider).is_some_and(|g| {
                g.direct && !g.denied
                    || g.models
                        .iter()
                        .any(|(m, original)| item.serves(m, original))
            })
    }
}

/// An ASCII header value. Keep the stored IDs unchanged in all other fields.
pub(crate) fn pin(provider: &str, id: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(provider.len() + 1 + id.len());
    for b in provider
        .bytes()
        .chain(std::iter::once(b'/'))
        .chain(id.bytes())
    {
        if b.is_ascii_graphic() && b != b'%' {
            out.push(char::from(b));
        } else {
            write!(out, "%{b:02X}").expect("writing to a string");
        }
    }
    out
}

#[derive(Clone, Copy)]
pub(crate) enum Item<'a> {
    Login(&'a Account),
    Key(&'a ProviderKey),
}
impl<'a> Item<'a> {
    fn id(self) -> &'a str {
        match self {
            Self::Login(a) => &a.id,
            Self::Key(k) => &k.id,
        }
    }
    pub(crate) fn serves(self, model: &str, original: &str) -> bool {
        match self {
            Self::Login(a) => {
                a.permits(model, original)
                    && (!a.agent.starts_with("plugin:")
                        || a.listed
                            .as_ref()
                            .is_none_or(|ids| ids.iter().any(|id| id == original)))
            }
            Self::Key(k) => k.models.as_ref().is_none_or(|ids| {
                ids.is_empty() || ids.iter().any(|id| id == model || id == original)
            }),
        }
    }
    pub(crate) fn label(self) -> String {
        match self {
            Self::Login(a) if a.label.is_empty() => a.user.clone(),
            Self::Login(a) => a.label.clone(),
            Self::Key(k) => k
                .label
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    let s = k.secret();
                    if s.len() <= 8 || !s.is_ascii() {
                        "•".repeat(s.len().min(8))
                    } else {
                        format!("{}…{}", &s[..4], &s[s.len() - 4..])
                    }
                }),
        }
    }
    fn row(self, p: &ProviderSettings, now: Timestamp) -> Value {
        let (kind, id, on) = match self {
            Self::Login(a) => ("account", a.id.clone(), a.current(now.as_millisecond())),
            Self::Key(k) => ("key", k.legacy_fingerprint(), k.enabled_at(now)),
        };
        let mut row = json!({"provider": p.id, "pin":pin(&p.id, &id), "id":id,
            "kind":kind, "label":self.label(), "on":p.enabled && on});
        if !p.name.is_empty() {
            row["providerName"] = json!(p.name);
        }
        if let Self::Login(a) = self {
            if !a.user.is_empty() {
                row["user"] = json!(a.user);
            }
            if !a.plan.is_empty() {
                row["plan"] = json!(a.plan);
            }
        }
        row
    }
}

pub(super) fn list(
    call: Call<'_>,
    g: &Generation,
    readings: Option<&Readings>,
    now: Timestamp,
) -> Response {
    let who = call.held();
    let scope = Scope::new(g, who);
    let only = call.query("provider").trim().to_lowercase();
    let asked = call.query("models").trim().to_ascii_lowercase();
    let full = asked == "full";
    let with_models = full || matches!(asked.as_str(), "1" | "true" | "yes");
    let mut data = vec![];
    let mut entries: Vec<&Entry> = vec![];
    let mut lists = vec![];
    let mut selected = vec![];
    for p in &g.providers.providers {
        if !only.is_empty() && only != p.id.to_lowercase() {
            continue;
        }
        let Some(readings) = readings.filter(|r| !r.unavailable_accounts.contains(&p.id)) else {
            if scope.includes_source(g, p) {
                return unavailable();
            }
            continue;
        };
        let items: Vec<_> = if let Some(accounts) = readings.accounts.get(&p.id) {
            accounts.iter().map(Item::Login).collect()
        } else if p.account_only {
            continue;
        } else {
            p.keys.iter().map(Item::Key).collect()
        };
        let start = data.len();
        for item in items.into_iter().filter(|a| scope.tells(&p.id, *a)) {
            data.push(item.row(p, now));
            selected.push((item, Vec::new()));
        }
        if !with_models || data.len() == start {
            continue;
        }
        let Some(list) = g.catalog.listing(&p.id) else {
            continue;
        };
        for e in &list.available {
            if !list.supports(e)
                || who.is_some_and(|w| !w.allows_model(&g.groups, &p.id, &e.model.id))
            {
                continue;
            }
            let mut used = false;
            for (item, indices) in &mut selected[start..] {
                if item.serves(&e.model.id, &e.original) {
                    indices.push(entries.len());
                    used = true;
                }
            }
            if used {
                entries.push(e);
                lists.push(list);
            }
        }
    }
    let prefs = &g.settings.preferences;
    let rows: Vec<_> = if full {
        let labelled = prefs.display_labels(call.agent);
        entries
            .iter()
            .zip(lists)
            .zip(prefs.labels(call.agent, &entries))
            .map(|((e, list), label)| {
                let mut row = models::model_row(e, Some(list), Some(&label), labelled);
                if row["display_name"].as_str().is_some_and(|s| !s.is_empty()) {
                    row["name"] = row["display_name"].clone();
                }
                if let Some(price) = g.prices.price(&e.provider, &e.model.id, now) {
                    row["pricing"] = json!(openrouter_pricing(&price));
                }
                row
            })
            .collect()
    } else {
        entries.iter().map(|e| json!(e.model.id)).collect()
    };
    for (row, (_, indices)) in data.iter_mut().zip(selected) {
        if !indices.is_empty() {
            row["models"] = Value::Array(indices.into_iter().map(|i| rows[i].clone()).collect());
        }
    }
    Json(json!({"object":"list", "data":data})).into_response()
}

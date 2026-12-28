//! Use the complete generation for permissions, then format only visible entries.
use super::{Call, forbidden};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use moepie_core::{
    access::Identity,
    catalog::{self, Entry, Kind, Preferences},
    routes::groups,
};
use moepie_protocol::Protocol;
use serde_json::{Value, json};

/// Stable account IDs, display handles and effective model availability, no credentials.
pub struct Account<'a> {
    pub provider: &'a str,
    pub id: &'a str,
    pub user: &'a str,
    pub serves: &'a dyn Fn(&str) -> bool,
}
pub struct Inventory<'a> {
    pub catalog: &'a catalog::Snapshot,
    pub preferences: &'a Preferences,
    pub groups: &'a groups::Snapshot,
    pub accounts: &'a [Account<'a>],
    pub plugin_providers: &'a [&'a str],
    /// Offered images, videos and decision entries from enabled providers.
    pub extra: &'a [Entry],
}
impl Inventory<'_> {
    pub(crate) fn serves(&self, who: &Identity, provider: &str, model: &str) -> bool {
        let mut refs = self
            .accounts
            .iter()
            .filter(|a| a.provider == provider)
            .peekable();
        if refs.peek().is_none() {
            return !self.plugin_providers.contains(&provider) && who.allows_account(provider, "");
        }
        refs.any(|a| who.allows_account(provider, a.id) && (a.serves)(model))
    }
    pub fn visible(&self, who: Option<&Identity>, e: &Entry) -> bool {
        if let Some(who) = who.filter(|id| id.restricted()) {
            return self.visible_with(Some(who), e, |p, m| self.serves(who, p, m));
        }
        if self.plugin_providers.is_empty() {
            return true;
        }
        let available = |p: &str, m: &str| {
            !self.plugin_providers.contains(&p)
                || self
                    .accounts
                    .iter()
                    .any(|a| a.provider == p && (a.serves)(m))
        };
        if let Some((_, members)) = self.groups.find(&e.id) {
            return members.is_empty()
                || members
                    .iter()
                    .any(|member| available(&member.provider, &member.model));
        }
        available(&e.provider, &e.model.id)
    }
    pub(crate) fn visible_with(
        &self,
        who: Option<&Identity>,
        e: &Entry,
        serves: impl Fn(&str, &str) -> bool,
    ) -> bool {
        if let Some((g, ms)) = self.groups.find(&e.id) {
            return who.is_none_or(|w| w.allows_group(self.groups, g, ms))
                && ms.iter().any(|m| serves(&m.provider, &m.model));
        }
        !e.provider.is_empty()
            && who.is_none_or(|w| w.allows_model(self.groups, &e.provider, &e.model.id))
            && serves(&e.provider, &e.model.id)
    }
    pub fn shown(&self, call: Call<'_>) -> Vec<&Entry> {
        if !call.allowed() {
            return vec![];
        }
        self.groups
            .listed(call.agent)
            .into_iter()
            .filter(|e| self.visible(call.who, e))
            .collect()
    }
    pub fn find(&self, call: Call<'_>, id: &str) -> Option<&Entry> {
        if !call.allowed() {
            return None;
        }
        self.lookup(id, &self.shown(call))
    }
    /// Direct lookup precedes the client's display filters. Key permissions
    /// still apply before either a qualified name or a bare alias can match.
    fn by_id(&self, call: Call<'_>, id: &str) -> Option<&Entry> {
        let permitted: Vec<_> = self
            .groups
            .catalog_of(call.agent)
            .map(|row| row.entry)
            .filter(|e| self.visible(call.who, e))
            .collect();
        self.lookup(id, &permitted)
    }
    fn lookup<'a>(&self, id: &str, shown: &[&'a Entry]) -> Option<&'a Entry> {
        let id = self.groups.canonical_ref(id);
        shown
            .iter()
            .copied()
            .find(|e| self.groups.canonical_ref(&e.id) == id)
            .or_else(|| {
                self.aliases(shown)
                    .into_iter()
                    .find(|(alias, _)| *alias == id)
                    .map(|(_, e)| e)
            })
    }
    pub(crate) fn aliases<'a>(&self, shown: &[&'a Entry]) -> Vec<(&'a str, &'a Entry)> {
        if !self.preferences.bare_model_ids {
            return vec![];
        }
        let visible: std::collections::HashMap<_, _> = shown
            .iter()
            .map(|&e| (self.groups.canonical_ref(&e.id), e))
            .collect();
        let mut taken: std::collections::HashSet<_> = shown.iter().map(|e| e.id.as_str()).collect();
        shown
            .iter()
            .copied()
            .filter_map(|e| {
                let id = e.model.id.as_str();
                if id.is_empty() || e.group.is_some() || !taken.insert(id) {
                    return None;
                }
                // Follow the request target first. A hidden target never falls
                // through to a different provider that happens to be visible.
                let target = if let Some(group) = self.groups.group_for(id) {
                    group
                } else {
                    let (p, m) = self.groups.resolve(id)?;
                    format!("{p}/{m}")
                };
                Some((id, *visible.get(&target)?))
            })
            .collect()
    }
}
fn object(e: &Entry, catalog: &catalog::Snapshot) -> Value {
    model_row(e, catalog.listing(&e.provider), None, false)
}
pub(super) fn model_row(
    e: &Entry,
    list: Option<&catalog::Listing>,
    label: Option<&str>,
    labelled: bool,
) -> Value {
    let m = &e.model;
    let thinks = m.reasoning || m.always_thinks || !m.efforts.is_empty();
    let name = if m.plain.is_empty() {
        &m.name
    } else {
        &m.plain
    };
    let levels: Vec<_> = m
        .efforts
        .iter()
        .map(|effort| json!({"effort":effort}))
        .collect();
    let mut row = json!({"id":e.id,"object":"model","type":"model","created":0,"created_at":"2025-01-01T00:00:00Z","owned_by":e.provider,"display_name":name,"reasoning":thinks,"supported_reasoning_levels":levels,"reasoning_levels":m.efforts});
    if !matches!(m.kind, Kind::Image | Kind::Video | Kind::Decision) {
        let mut params = vec!["tools", "tool_choice"];
        if thinks {
            params.push("reasoning");
        }
        row["tool_call"] = json!(true);
        row["supported_parameters"] = json!(params);
    }
    if m.context > 0 {
        for k in ["context_window", "context_length", "max_input_tokens"] {
            row[k] = json!(m.context)
        }
    }
    if e.published_output() > 0 {
        row["max_output_tokens"] = json!(e.published_output())
    }
    let endpoints: Vec<_> = list
        .filter(|_| e.group.is_none() && !matches!(m.kind, Kind::Image | Kind::Video))
        .into_iter()
        .flat_map(|list| &list.protocols)
        .filter(|p| m.apis.is_empty() || m.apis.contains(p))
        .filter_map(|p| match p {
            Protocol::Chat => Some(crate::CHAT),
            Protocol::Responses => Some(crate::RESPONSES),
            Protocol::Messages => Some(crate::MESSAGES),
            _ => None,
        })
        .collect();
    if !endpoints.is_empty() {
        row["native_endpoints"] = json!(endpoints)
    }
    if let Some(input) = &m.inputs {
        row["modalities"]["input"] = json!(input)
    }
    if let Some(output) = &m.outputs {
        row["modalities"]["output"] = json!(output)
    }
    if !m.tiers.is_empty() {
        row["service_tiers"] = json!(m.tiers)
    }
    if let Some(label) = label {
        if labelled {
            row["display_name"] = json!(label);
        }
        row["magpie_label"] = json!(label);
    }
    row
}
fn extra(call: Call<'_>, e: &Entry, catalog: &catalog::Snapshot) -> Option<Value> {
    let (key, kind) = match e.model.kind {
        Kind::Image => ("x-magpie-drawers", "image"),
        Kind::Video => ("x-magpie-videomakers", "video"),
        Kind::Decision => ("x-magpie-deciders", "decision"),
        _ => return None,
    };
    if call.header(key).is_empty() {
        return None;
    }
    let mut row = object(e, catalog);
    row["kind"] = json!(kind);
    if kind == "decision" {
        row["native_endpoints"] = json!(["/v1/systemone"])
    } else {
        let name = if e.model.name.is_empty() {
            &e.model.id
        } else {
            &e.model.name
        };
        row["display_name"] = json!(name);
        row["magpie_label"] = json!(format!("{name} · {}", e.provider_name));
        let mut input = vec!["text"];
        if e.images || e.model.images || kind == "video" {
            input.push("image")
        }
        row["modalities"] = json!({"input":input,"output":[kind]});
    }
    Some(row)
}
pub fn list(call: Call<'_>, source: &Inventory<'_>) -> Response {
    if !call.allowed() {
        return forbidden();
    }
    let shown = source.shown(call);
    let relay = !call.header("x-magpie-drawers").is_empty();
    let labelled = !relay && source.preferences.display_labels(call.agent);
    let labels = source.preferences.labels(call.agent, &shown);
    let mut data: Vec<_> = shown
        .iter()
        .zip(&labels)
        .map(|(e, label)| {
            model_row(
                e,
                source.catalog.listing(&e.provider),
                Some(label),
                labelled,
            )
        })
        .collect();
    if source.preferences.bare_model_ids && !relay {
        for (id, e) in source.aliases(&shown) {
            if let Some(i) = shown.iter().position(|entry| entry.id == e.id) {
                let mut row = data[i].clone();
                row["id"] = json!(id);
                data.push(row);
            }
        }
    }
    let extras: Vec<_> = source
        .extra
        .iter()
        .filter(|e| source.visible(call.who, e))
        .filter_map(|e| extra(call, e, source.catalog).map(|row| (e, row)))
        .collect();
    let decisions: Vec<_> = extras
        .iter()
        .filter_map(|(e, _)| (e.model.kind == Kind::Decision).then_some(*e))
        .collect();
    let mut labels = source.preferences.labels("", &decisions).into_iter();
    for (e, mut row) in extras {
        if e.model.kind == Kind::Decision {
            row["magpie_label"] = json!(labels.next());
        }
        data.push(row);
    }
    if call.query("format") == "text" {
        return data
            .iter()
            .filter_map(|row| row["id"].as_str())
            .map(|id| format!("{id}\n"))
            .collect::<String>()
            .into_response();
    }
    let mut out = json!({"object":"list","has_more":false});
    if let (Some(first), Some(last)) = (data.first(), data.last()) {
        out["first_id"] = first["id"].clone();
        out["last_id"] = last["id"].clone();
    }
    out["data"] = Value::Array(data);
    Json(out).into_response()
}
pub fn one(call: Call<'_>, source: &Inventory<'_>, id: &str) -> Response {
    if !call.allowed() {
        return forbidden();
    }
    match source.by_id(call, id) {
        Some(e) => {
            let mut v = object(e, source.catalog);
            if source.groups.canonical_ref(id) != source.groups.canonical_ref(&e.id) {
                v["id"] = json!(id);
            }
            Json(v).into_response()
        }
        None => crate::error(StatusCode::NOT_FOUND, "unknown model"),
    }
}

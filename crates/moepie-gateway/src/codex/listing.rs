//! Project the pinned directory into the signed-in client's model list.
use super::{
    host::Catalog,
    models::{self, Window},
};
use crate::{Gateway, live::Frame, plan::Readings};
use moepie_core::{access::Identity, catalog::Entry};
use serde_json::Value;

fn serves(who: &Identity, data: &Readings, provider: &str, model: &str) -> bool {
    data.accounts.get(provider).map_or_else(
        || who.allows_account(provider, ""),
        |rows| {
            rows.iter().any(|a| {
                !a.disabled
                    && who.allows_account(provider, &a.id)
                    && a.models
                        .as_ref()
                        .is_none_or(|ids| ids.is_empty() || ids.iter().any(|s| s == model))
            })
        },
    )
}
fn allowed(g: &Gateway, f: &Frame, data: &Readings, e: &Entry) -> bool {
    let Some(who) = g.identity.as_deref().filter(|id| id.restricted()) else {
        return true;
    };
    let groups = &f.generation.groups;
    if let Some((group, members)) = groups.find(&e.id) {
        return who.allows_group(groups, group, members)
            && members
                .iter()
                .any(|m| serves(who, data, &m.provider, &m.model));
    }
    who.allows_model(groups, &e.provider, &e.model.id)
        && serves(who, data, &e.provider, &e.model.id)
}
pub(super) fn visible(g: &Gateway, f: &Frame, data: &Readings, cfg: &mut Catalog) -> Vec<Value> {
    let generation = &f.generation;
    let prefs = &generation.settings.preferences;
    let options = &mut cfg.options;
    if let Some(order) = prefs.ordered_models.get("codex") {
        options.order = Some(
            order
                .iter()
                .cloned()
                .enumerate()
                .map(|(i, s)| (s, i))
                .collect(),
        );
    }
    if let Some(picked) = prefs.picked_models.get("codex") {
        options.picked = Some(picked.iter().cloned().collect());
    }
    options.off.extend(prefs.own_models_hidden.iter().cloned());
    if g.identity.as_ref().is_some_and(|id| id.restricted()) {
        cfg.cached.clear();
    }
    let window = || {
        if prefs.compact_at == 0 {
            Window::Default(cfg.window)
        } else {
            Window::Configured(prefs.compact_at)
        }
    };
    prefs
        .for_agent(&generation.catalog, "codex")
        .into_iter()
        .chain(generation.groups.entries().iter().map(|e| &e.entry))
        .filter(|e| allowed(g, f, data, e))
        .map(|e| {
            models::listed(
                e,
                &cfg.prompt,
                prefs.agent_efforts.get(&e.id).map_or("", String::as_str),
                &cfg.tiers,
                window(),
            )
        })
        .collect()
}

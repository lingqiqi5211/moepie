//! Project the pinned directory into the signed-in client's model list.
use super::{
    host::{Catalog, GENERIC_PROMPT},
    models::{self, Window},
};
use crate::{Gateway, live::Frame, own::accounts::Item, plan::Readings};
use serde_json::Value;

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
    let restricted = g.identity.as_deref().filter(|id| id.restricted());
    if restricted.is_some() {
        cfg.cached.clear();
    }
    let window = || {
        if prefs.compact_at == 0 {
            Window::Default(cfg.window)
        } else {
            Window::Configured(prefs.compact_at)
        }
    };
    let prompt = if cfg.prompt.is_empty() {
        GENERIC_PROMPT
    } else {
        &cfg.prompt
    };
    let now = g.services().clock.now();
    crate::own::wire::catalog::with_inventory(f, now, |inv| {
        let serves = |provider: &str, model: &str| {
            let plugin = f.plugins.as_ref().is_some_and(|p| p.owns(provider));
            if plugin && data.unavailable_accounts.contains(provider) {
                return false;
            }
            let Some(rows) = data.accounts.get(provider) else {
                // The signed-in snapshot can outlive the last login.
                return !plugin
                    && !generation
                        .providers
                        .get(provider)
                        .is_some_and(|p| p.account_only)
                    && restricted.is_none_or(|who| inv.serves(who, provider, model));
            };
            if !plugin && provider != "codex" && restricted.is_none() {
                return true;
            }
            let original = inv
                .groups
                .lookup(&format!("{provider}/{model}"))
                .map_or(model, |entry| entry.original.as_str());
            rows.iter().any(|a| {
                a.current(now.as_millisecond())
                    && restricted.is_none_or(|who| who.allows_account(provider, &a.id))
                    && if plugin {
                        Item::Login(a).serves(model, original)
                    } else {
                        a.permits(model, original)
                    }
            })
        };
        inv.groups
            .listed("codex")
            .into_iter()
            .filter(|e| inv.visible_with(restricted, e, serves))
            .map(|e| {
                models::listed(
                    e,
                    prompt,
                    prefs.agent_efforts.get(&e.id).map_or("", String::as_str),
                    &cfg.tiers,
                    window(),
                )
            })
            .collect()
    })
}

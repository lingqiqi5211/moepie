use super::super::accounts::Item;
use super::*;
use crate::plan::Readings;
use models::{Account, Inventory};

/// Only enabled credentials that can actually serve the named model count
/// toward the account grant. No credentials are copied into the inventory.
pub(crate) fn with_inventory<T>(
    frame: &Frame,
    now: Timestamp,
    f: impl FnOnce(&Inventory<'_>) -> T,
) -> T {
    with_readings(frame, now, &frame.plugin_readings(), f)
}

pub(crate) fn with_readings<T>(
    frame: &Frame,
    now: Timestamp,
    readings: &Readings,
    f: impl FnOnce(&Inventory<'_>) -> T,
) -> T {
    let g = &frame.generation;
    let preferences = &g.settings.preferences;
    let mut extra = Vec::new();
    let mut rules = Vec::new();
    let mut plugin_providers = Vec::new();
    for p in &g.providers.providers {
        let Some(list) = g.catalog.listing(&p.id) else {
            continue;
        };
        if p.enabled && p.ready(now) {
            extra.extend(
                list.media
                    .iter()
                    .chain(&list.decisions)
                    .filter(|e| !preferences.disabled(&p.id, &e.model.id))
                    .map(|e| e.as_ref().clone()),
            );
        }
        let mut add = |id, user, item| rules.push((&p.id, id, user, list, item));
        let plugin = frame.plugins.as_ref().filter(|d| d.owns(&p.id));
        if plugin.is_some() {
            plugin_providers.push(p.id.as_str());
        }
        if let Some(seats) = readings.accounts.get(&p.id) {
            if p.enabled
                && plugin.is_none_or(|d| d.serving(&p.id).is_some())
                && !readings.unavailable_accounts.contains(&p.id)
            {
                for seat in seats {
                    if seat.current(now.as_millisecond()) {
                        add(seat.id.as_str(), seat.user.as_str(), Item::Login(seat));
                    }
                }
            }
        } else if plugin.is_none() {
            for k in p.enabled_keys(now) {
                add(&k.id, k.label.as_deref().unwrap_or(&k.id), Item::Key(k));
            }
        }
    }
    let rules: Vec<_> = rules
        .into_iter()
        .map(|(provider, id, user, list, item)| {
            (provider, id, user, move |model: &str| {
                // Group members can be served even when their provider is unlisted.
                let entry = g.groups.lookup(&format!("{provider}/{model}")).or_else(|| {
                    list.media
                        .iter()
                        .chain(&list.decisions)
                        .find(|e| e.model.id == model)
                        .map(AsRef::as_ref)
                });
                // For API keys, a plan or discovery miss may still serve as a fallback.
                entry.is_some_and(|e| item.serves(&e.model.id, &e.original))
            })
        })
        .collect();
    let accounts: Vec<_> = rules
        .iter()
        .map(|(provider, id, user, serves)| Account {
            provider,
            id,
            user,
            serves,
        })
        .collect();
    f(&Inventory {
        catalog: &g.catalog,
        groups: &g.groups,
        preferences,
        accounts: &accounts,
        plugin_providers: &plugin_providers,
        extra: &extra,
    })
}
pub(crate) async fn discovery(g: Gateway, req: Request, id: Option<String>) -> Response {
    let (parts, _) = req.into_parts();
    blocking(move || discover(g, parts, id.as_deref())).await
}
fn discover(g: Gateway, parts: axum::http::request::Parts, id: Option<&str>) -> Response {
    let frame = g.pin();
    let request = axum::http::Request::from_parts(parts, &[][..]);
    let Some(caller) = request.extensions().get::<Caller>() else {
        return super::super::forbidden();
    };
    let call = Call::authenticated(&request, caller);
    with_inventory(&frame, g.services().clock.now(), |inv| {
        if let Some(id) = id {
            return models::one(call, inv, id);
        }
        match request.uri().path() {
            "/v1beta/models" => crate::gemini::models(inv.shown(call)),
            "/models" | "/v1/models" => models::list(call, inv),
            _ => info::get(
                call,
                &info::Info {
                    version: env!("CARGO_PKG_VERSION"),
                    window: false,
                    pid: std::process::id(),
                    serves: "serve",
                    apis: &[
                        crate::CHAT,
                        crate::RESPONSES,
                        crate::MESSAGES,
                        "/v1beta/models/{model}:generateContent",
                        crate::INTERACTIONS,
                        "/v1/magpie/accounts",
                        "/v1/magpie/quotas",
                        "/v1/magpie/quotas/history",
                        "/v1/magpie/usage",
                        "/v1/magpie/usage/requests",
                        "/v1/magpie/route",
                        "/v1/magpie/trace",
                    ],
                    models: inv
                        .groups
                        .catalog_of("")
                        .filter(|row| inv.visible(call.who, row.entry))
                        .count(),
                },
            ),
        }
    })
}

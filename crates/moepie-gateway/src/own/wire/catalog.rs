use super::*;
use crate::live::Generation;
use models::{Account, Inventory};
use moepie_core::catalog::Snapshot;

/// Only enabled credentials that can actually serve the named model count
/// toward the account grant. No credentials are copied into the inventory.
pub(crate) fn with_inventory<T>(
    frame: &Frame,
    now: Timestamp,
    f: impl FnOnce(&Inventory<'_>) -> T,
) -> T {
    let g = &frame.generation;
    let preferences = &g.settings.preferences;
    let mut extra = Vec::new();
    let mut rules = Vec::new();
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
        for k in p.enabled_keys(now) {
            rules.push((p, k, move |model: &str| {
                let entry = g.catalog.lookup(&format!("{}/{model}", p.id)).or_else(|| {
                    list.media
                        .iter()
                        .chain(&list.decisions)
                        .find(|e| e.model.id == model)
                        .map(AsRef::as_ref)
                });
                entry.is_some_and(|e| list.serves(k, e))
            }));
        }
    }
    let accounts: Vec<_> = rules
        .iter()
        .map(|(p, k, serves)| Account {
            provider: &p.id,
            id: &k.id,
            user: k.label.as_deref().unwrap_or(&k.id),
            serves,
        })
        .collect();
    f(&Inventory {
        catalog: &g.catalog,
        groups: &g.groups,
        preferences,
        accounts: &accounts,
        extra: &extra,
    })
}
pub(crate) fn discovery(g: Gateway, req: Request, id: Option<&str>) -> Response {
    let frame = g.pin();
    let (parts, _) = req.into_parts();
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
                        "/v1/magpie/quotas",
                        "/v1/magpie/quotas/history",
                        "/v1/magpie/usage",
                        "/v1/magpie/usage/requests",
                        "/v1/magpie/route",
                        "/v1/magpie/trace",
                    ],
                    models: inv.shown(call).len(),
                },
            ),
        }
    })
}
/// Run the existing Gemini formatter over visible entries only, including
/// its duplicate-name check. This presentation frame never enters routing.
pub(crate) async fn gemini(mut g: Gateway, req: Request) -> Response {
    let frame = g.pin();
    let (parts, _) = req.into_parts();
    let request = axum::http::Request::from_parts(parts, &[][..]);
    let Some(caller) = request.extensions().get::<Caller>() else {
        return super::super::forbidden();
    };
    let call = Call::authenticated(&request, caller);
    let catalog = with_inventory(&frame, g.services().clock.now(), |inv| {
        Snapshot::presentation(inv.shown(call))
    });
    let old = &frame.generation;
    let generation = Generation {
        catalog: Arc::new(catalog),
        settings: old.settings.clone(),
        serial: old.serial,
        providers: old.providers.clone(),
        groups: old.groups.clone(),
        prices: old.prices.clone(),
    };
    let view = Arc::new(Frame::new(Arc::new(generation), None));
    g.source = Arc::new(move || view.clone());
    crate::gemini::models(g).await
}

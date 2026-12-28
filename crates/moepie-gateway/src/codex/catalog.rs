//! Codex's model_catalog_url for a caller using this gateway as a provider.
use super::{listing, models};
use crate::{Gateway, live::Frame};
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use moepie_core::{
    clock::Timestamp,
    usage::{SqliteLedger, UsageView},
};
use std::time::Duration;

pub(crate) async fn get(g: Gateway) -> Response {
    let frame = g.pin();
    let now = g.services().clock.now();
    let Some(data) = frame
        .account_readings(g.services().accounts.as_deref(), now)
        .await
    else {
        return crate::failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "account directory unavailable",
            moepie_protocol::Protocol::Chat,
        );
    };
    let mut config = g
        .services()
        .accounts
        .as_ref()
        .map_or_else(Default::default, |host| {
            host.catalog(g.caller_key(), &HeaderMap::new(), "")
        });
    let rows = listing::visible(&g, &frame, &data, &mut config);
    let used = if rows.len() > 100 {
        used(&g, &frame, now).await
    } else {
        Vec::new()
    };
    let catalog = models::catalog(rows, &used);
    let mut response = Response::new(Body::from(catalog.body));
    *response.status_mut() = catalog.status;
    *response.headers_mut() = catalog.headers;
    response
}

async fn used(g: &Gateway, frame: &Frame, now: Timestamp) -> Vec<String> {
    let Some(root) = g.services().root.clone() else {
        return Vec::new();
    };
    let caller = g.caller_key().to_owned();
    let view = UsageView {
        prices: frame.generation.prices.clone(),
        names: UsageView::reporting_names(&frame.generation.settings, true),
    };
    let work = tokio::task::spawn_blocking(move || {
        SqliteLedger::reporting(&root, view)
            .codex_choices(&caller, now)
            .unwrap_or_default()
    });
    tokio::time::timeout(Duration::from_secs(5), work)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
}

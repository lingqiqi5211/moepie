//! Real gateway authentication with a sandboxed key file.
use axum::{Router, http::HeaderValue};
use moepie_core::{
    access::{Credential, Edit, KeyStore},
    clock::Timestamp,
};
use moepie_gateway::{
    Gateway,
    body::{Reader, room::Room},
    guard::{Guard, Policy},
};
use std::sync::Arc;

pub fn routes(gateway: &Gateway, keys: KeyStore) -> Router {
    let guard = Guard {
        policy: Arc::new(Policy::new(None, "")),
        keys,
        throttle: Default::default(),
        clock: gateway.services().clock.clone(),
    };
    moepie_gateway::guarded_routes(
        gateway.clone(),
        Reader::catalog(Room::for_memory(0)),
        Router::new(),
        tokio::sync::watch::channel(guard).1,
    )
}

// A dedicated loopback endpoint supplies only a header, before the real guard.
// This also covers WebSocket upgrades and their per-turn credential checks.
pub fn with_key(gateway: &Gateway, keys: KeyStore, key: &Credential) -> Router {
    let mut value = HeaderValue::from_str(key.secret()).unwrap();
    value.set_sensitive(true);
    routes(gateway, keys).layer(axum::middleware::map_request(
        move |mut req: axum::extract::Request| {
            req.headers_mut().insert("x-api-key", value.clone());
            async move { req }
        },
    ))
}

pub fn edit(keys: &KeyStore, key: &Credential, change: Edit, now: Timestamp) {
    keys.edit(&key.key.id, &keys.list().unwrap().revision, change, now)
        .unwrap();
}

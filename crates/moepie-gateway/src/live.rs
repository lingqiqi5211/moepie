//! Immutable routing inputs. Gateway settings join this generation when the
//! server publishes it. Mutable cooldowns, affinity and reservations live outside.

use std::sync::Arc;

use moepie_core::{catalog, pricing::PriceLookup, providers::ProviderSet, routes::groups};

pub struct Generation {
    pub serial: u64,
    pub providers: Arc<ProviderSet>,
    pub catalog: Arc<catalog::Snapshot>,
    pub groups: Arc<groups::Snapshot>,
    pub prices: Arc<dyn PriceLookup>,
}

pub trait Live: Send + Sync {
    /// Pin one generation for the request, or one per WebSocket turn.
    fn current(&self) -> Arc<Generation>;
}

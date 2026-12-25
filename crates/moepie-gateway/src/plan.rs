//! One expanded route. Planning and ordering belong to the gateway planner.
use moepie_core::{
    providers::{ProviderKey, ProviderSettings},
    routes::{PlanRow, groups::Policy},
};
use std::sync::Arc;

#[derive(Clone)]
pub enum Credential {
    None,
    Key(ProviderKey),
    Account {
        id: String,
        agent: String,
        user: String,
    },
}

#[derive(Clone)]
pub struct Candidate {
    pub provider: Arc<ProviderSettings>,
    pub credential: Credential,
    /// `key` is outage::Target::key (stable even for one key). `member`
    /// supplies model, effort, fast and group ancestry, also for direct routes.
    pub row: PlanRow,
    pub policy: Policy,
    pub fallback: bool,
    /// One-based rank before rests and exhaustion. Zero if not ranked.
    pub place: usize,
}

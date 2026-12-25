//! Request planning. All input is borrowed from one generation and one
//! observation of gateway state. Only the scheduler may advance its turns.
use crate::{affinity, live::Generation, session::Session};
use moepie_core::{
    access::Identity,
    allowance::Allowance,
    providers::{ProviderKey, ProviderSettings},
    routes::{
        PlanRow, Planning, RuleHit, Scheduler, Skip,
        groups::{Policy, RuleRequest},
    },
};
use moepie_protocol::{Protocol, ir::Request};
use std::{collections::HashMap, sync::Arc};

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

/// Owned by the attempt loop. Never expose credentials or log the whole plan.
#[derive(Default)]
pub struct Plan {
    pub order: Vec<Candidate>,
    pub left: Vec<LeftOut>,
    /// Retry only after a model refusal from the listed credentials.
    pub unlisted: Vec<Candidate>,
    pub pinned: Option<String>,
    pub scope: String,
    pub affinity: Option<affinity::Decision>,
    pub rules: Vec<(String, RuleHit)>,
}

#[derive(Debug, Clone)]
pub struct LeftOut {
    pub provider: String,
    pub model: String,
    /// Opaque outage key. No secret or login label.
    pub key: String,
    pub reason: Skip,
    pub detail: String,
    pub until_ms: Option<i64>,
}

#[derive(Debug, Default)]
pub struct NoRoute {
    pub status: u16,
    pub message: String,
    pub retry_after: Option<u64>,
    pub recover_at_ms: Option<i64>,
    pub left: Vec<LeftOut>,
}

/// Routing projection of chat::Ask. Supply the portable IR when available.
pub struct Query<'a> {
    pub model: &'a str,
    pub protocol: Protocol,
    pub pin: &'a str,
    pub request: Option<&'a Request>,
}

impl<'a> From<&crate::chat::Ask<'a>> for Query<'a> {
    fn from(ask: &crate::chat::Ask<'a>) -> Self {
        Self {
            model: ask.model,
            protocol: ask.protocol,
            pin: ask
                .headers
                .get("x-magpie-account")
                .and_then(|h| h.to_str().ok())
                .unwrap_or_default(),
            request: None,
        }
    }
}

/// Account discovery supplies stable IDs and user order, never login secrets.
#[derive(Default)]
pub struct Account {
    pub id: String,
    pub agent: String,
    pub user: String,
    pub disabled: bool,
    pub expires_ms: Option<i64>,
    pub models: Option<Vec<String>>,
    pub listed: Option<Vec<String>>,
    pub weight: i32,
}

#[derive(Default)]
pub struct Readings {
    /// Provider ID to logins. A present empty list means no usable login.
    pub accounts: HashMap<String, Vec<Account>>,
    /// Stable outage key to the latest usage and lane observations.
    pub allowances: HashMap<String, Allowance>,
    pub busy: std::collections::HashSet<String>,
    pub budgets: HashMap<String, Budget>,
    pub caps: HashMap<String, Cap>,
}

#[derive(Default)]
pub struct Budget {
    pub period: String,
    pub currency: String,
    pub limit: f64,
    pub spent: f64,
    pub flight: f64,
    pub unread: bool,
    pub renew_ms: Option<i64>,
}

#[derive(Default)]
pub struct Cap {
    pub percent: u8,
    pub no_credits: bool,
    pub unread: String,
}

/// The caller prepares these observations before entering the scheduler.
/// `planning.now` is the only clock. Use Peek for previews, Advance once per call.
pub struct View<'a> {
    pub planning: Planning<'a>,
    pub readings: &'a Readings,
    pub identity: Option<&'a Identity>,
    pub session: Option<(&'a Session, &'a affinity::Affinity)>,
    pub facts: RuleRequest,
    /// Already decided turns, keyed by canonical group ID.
    pub turns: HashMap<String, RuleHit>,
}

pub fn plan(
    generation: &Generation,
    scheduler: &mut Scheduler,
    view: &View<'_>,
    ask: &Query<'_>,
) -> Result<Plan, NoRoute> {
    let _ = (generation, scheduler, view, ask);
    Err(NoRoute {
        status: 503,
        message: "planner unavailable".into(),
        ..Default::default()
    })
}

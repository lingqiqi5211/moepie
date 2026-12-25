//! Request planning. All input is borrowed from one generation and one
//! observation of gateway state. Advance consumes turns and reserves openings.
mod expand;
mod explain;
mod rules;

use crate::{affinity, live::Generation, session::Session};
use expand::Expansion;
use moepie_core::{
    access::Identity,
    allowance::Allowance,
    providers::{ProviderKey, ProviderSet, ProviderSettings},
    routes::{
        self, PlanRow, Planning, RuleHit, Scheduler, Skip, TimeZone,
        groups::{Group, Member, Policy, RuleRequest},
    },
};
use moepie_protocol::{Protocol, ir::Request};
pub use rules::work_dir;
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
    pub asked_effort: String,
    /// Context-limited alternatives retained for the attempt loop.
    pub small: Vec<Candidate>,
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
    /// Usage and threshold of the fullest window holding this account.
    pub window: Option<(f64, u8)>,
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
    pub plan: String,
    pub disabled: bool,
    pub expires_ms: Option<i64>,
    pub models: Option<Vec<String>>,
    pub listed: Option<Vec<String>>,
    pub weight: i32,
}

/// Prepared once with the generation. ProviderSet stores settings by value,
/// while candidates must retain shared ownership after scheduling.
pub struct Directory {
    source: Arc<ProviderSet>,
    groups: Arc<routes::groups::Snapshot>,
    aliases: rules::Aliases,
    providers: HashMap<String, Arc<ProviderSettings>>,
}
impl Directory {
    pub fn new(generation: &Generation) -> Self {
        let source = generation.providers.clone();
        let providers = source
            .providers
            .iter()
            .map(|p| (p.id.clone(), Arc::new(p.clone())))
            .collect();
        Self {
            source,
            providers,
            groups: generation.groups.clone(),
            aliases: rules::Aliases::new(generation),
        }
    }
}

#[derive(Default)]
pub struct Readings {
    /// Provider ID to logins. A present empty list means no usable login.
    pub accounts: HashMap<String, Vec<Account>>,
    /// Stable outage key to the latest usage and lane observations.
    pub allowances: HashMap<String, Allowance>,
    pub credits_last: std::collections::HashSet<String>,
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
    /// Per-window overrides keyed by normalized window name. 100 lifts the cap.
    pub windows: HashMap<String, u8>,
    pub no_credits: bool,
    pub unread: String,
}

/// The caller prepares these observations before entering the scheduler.
/// `planning.now` is the only clock. Use Peek for previews, Advance once per call.
pub struct View<'a> {
    pub planning: Planning<'a>,
    pub directory: &'a Directory,
    pub zone: &'a TimeZone,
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
    if !Arc::ptr_eq(&generation.providers, &view.directory.source)
        || !Arc::ptr_eq(&generation.groups, &view.directory.groups)
    {
        return Err(explain::error(503, "provider snapshot unavailable"));
    }
    let (name, effort) = rules::name(generation, view.directory, ask)?;
    let groups = &generation.groups;
    let target = groups
        .group_for(&name)
        .or_else(|| groups.stand_in(&name).map(str::to_owned))
        .unwrap_or_else(|| name.clone());
    let facts = rules::facts(view, ask);
    let mut work = Expansion::new(generation, view, ask.protocol, facts);
    let mut result = Plan {
        asked_effort: effort,
        ..Default::default()
    };
    let root = groups.find(&target);
    let (mode, routing) = if let Some((group, members)) = root {
        if view
            .identity
            .is_some_and(|who| !who.allows_group(groups, group, members))
        {
            return Err(explain::denied(false));
        }
        if members.is_empty() {
            return Err(explain::empty(generation, view, &name, group));
        }
        if members.iter().all(|m| work.decision(m)) {
            return Err(explain::decision(group, view));
        }
        result.scope = format!("group/{}", group.id);
        work.add(scheduler, Some(group), members, false);
        (group.affinity.clone(), group.routing.clone())
    } else {
        let member = work.direct(&target, &name)?;
        result.scope = member.id.clone();
        let p = &view.directory.providers[&member.provider];
        work.provider(scheduler, &member, p);
        (
            expand::setting(p, "affinity"),
            expand::setting(p, "routing"),
        )
    };
    work.finish(&mut result);
    apply_affinity(&mut work, scheduler, &mut result, (&mode, &routing), root);
    if result.order.is_empty() {
        return Err(work.refusal(&name, result.left));
    }
    if let Some((group, members)) = root {
        rules::apply(&mut result, group, members, &work);
    }
    let pin = ask.pin.trim();
    if !pin.is_empty()
        && let Err(refusal) = work.pin(&mut result, pin)
    {
        // A rejected request never reaches the attempt loop's release path.
        if view.planning.mode == routes::Mode::Advance
            && let Some((session, table)) = view.session
        {
            table.opened(session.key(view.identity.map_or("", |id| &id.key_id), &result.scope));
        }
        return Err(refusal);
    }
    rules::roomy(&mut result, &work);
    work.probe(&mut result);
    Ok(result)
}

fn apply_affinity(
    work: &mut Expansion<'_>,
    scheduler: &mut Scheduler,
    result: &mut Plan,
    (mode, routing): (&str, &str),
    root: Option<(&Group, &[Member])>,
) {
    let view = work.view;
    let Some((session, table)) = view.session else {
        return;
    };
    let key = session.key(view.identity.map_or("", |id| &id.key_id), &result.scope);
    let now = view.planning.now.as_millisecond();
    if mode == "strict"
        && let Some(owner) = table.get(key, now)
    {
        work.strict(&owner, result);
    }
    if result.order.is_empty() {
        return;
    }
    let independent = root.is_some_and(|(_, members)| {
        members.iter().any(|m| {
            let own: String = expand::setting(&view.directory.providers[&m.provider], "routing");
            m.path.len() > 1 || !own.is_empty() && own != routing
        })
    });
    let policy = affinity::Policy {
        turn: session.turn,
        mode,
        routing,
        group: root.is_some(),
        independent,
    };
    let decision = table.decide(key, policy, &result.order, (now, view.planning.mode));
    decision.apply(scheduler, &mut result.order);
    if decision.why == "strict" {
        let owner = &result.order[0];
        result
            .unlisted
            .retain(|c| c.row.key == owner.row.key && c.row.member.model == owner.row.member.model);
    }
    result.affinity = Some(decision);
}

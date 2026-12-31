//! Request planning. All input is borrowed from one generation and one
//! observation of gateway state. Advance consumes turns and reserves openings.
mod expand;
mod explain;
mod pin;
mod rules;

use crate::{
    affinity,
    live::Generation,
    session::{Session, SessionKey},
};
use expand::Expansion;
pub(crate) use expand::setting;
use moepie_core::{
    access::Identity,
    allowance::Allowance,
    providers::{ProviderKey, ProviderSet, ProviderSettings},
    routes::{
        self, PlanRow, Planning, Scheduler, Skip, TimeZone,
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
    /// One explicit test of a stopped credential. No retries or routing feedback.
    pub test_off: bool,
    pub scope: String,
    pub asked_effort: String,
    /// Context-limited alternatives retained for the attempt loop.
    pub small: Vec<Candidate>,
    /// Eligible seats held for no credits and ordinary lanes omitted as cooling.
    pub week_held: Vec<Candidate>,
    pub cooling: Vec<Candidate>,
    pub affinity: Option<affinity::Decision>,
    pub routing_key: Option<SessionKey>,
    pub rules: Vec<AppliedRule>,
}

pub struct AppliedRule {
    pub path: Vec<String>,
    pub key: Option<SessionKey>,
    pub decision: affinity::RuleDecision,
}

/// Request-local classifier output. An empty value means no classifier was needed.
#[derive(Default)]
pub struct Classification {
    pub intent: String,
    pub effort: String,
}

#[derive(Debug)]
pub struct RuleNeed {
    pub path: Vec<String>,
    pub key: SessionKey,
    pub group: Group,
    pub members: Vec<Member>,
    pub facts: RuleRequest,
}

#[derive(Debug)]
pub enum PlanError {
    Refused(NoRoute),
    Need(Box<RuleNeed>),
}
impl From<NoRoute> for PlanError {
    fn from(value: NoRoute) -> Self {
        Self::Refused(value)
    }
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

fn left(s: &routes::Skipped) -> LeftOut {
    LeftOut {
        provider: s.member.provider.clone(),
        model: s.member.model.clone(),
        key: s.key.clone(),
        reason: s.reason,
        detail: format!("{:?}", s.reason),
        until_ms: None,
        window: None,
    }
}

#[derive(Debug, Default)]
pub struct NoRoute {
    /// The name, alternatives and reason have already passed account visibility checks.
    pub scoped_pin: bool,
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
                .get(crate::codex::upstream::PIN)
                .and_then(|h| std::str::from_utf8(h.as_bytes()).ok())
                .unwrap_or_default(),
            request: None,
        }
    }
}

/// Account discovery supplies stable IDs and user order, never login secrets.
#[derive(Clone, Default)]
pub struct Account {
    pub label: String,
    /// Only an explicit stop, never an expired, lapsed or switch-only login.
    pub test_off: bool,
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

impl Account {
    pub(crate) fn current(&self, now_ms: i64) -> bool {
        !self.disabled && self.expires_ms.is_none_or(|t| t > now_ms)
    }
    pub(crate) fn permits(&self, model: &str, original: &str) -> bool {
        !barred(&self.models, model, original)
            || self.agent == "codex" && model.eq_ignore_ascii_case("codex-auto-review")
    }
}
pub(crate) fn barred(ids: &Option<Vec<String>>, model: &str, own: &str) -> bool {
    ids.as_ref()
        .is_some_and(|ids| !ids.is_empty() && !ids.iter().any(|id| id == model || id == own))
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

/// Shared across requests. Test fixtures and hosts can still build pools in place.
#[derive(Clone, Default)]
pub struct Pools(Arc<HashMap<String, Vec<Account>>>);
impl std::ops::Deref for Pools {
    type Target = HashMap<String, Vec<Account>>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for Pools {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

#[derive(Default)]
pub struct Readings {
    /// Provider ID to logins. A present empty list means no usable login.
    pub accounts: Pools,
    /// Subscription providers that could not be read. Never block API key routes.
    pub unavailable_accounts: Arc<std::collections::HashSet<String>>,
    /// Defaults declared by the owning plugin in this frame.
    pub plugin_max_accounts: HashMap<String, usize>,
    /// Stable outage key to the latest usage and lane observations.
    pub allowances: HashMap<String, Allowance>,
    pub credits_last: std::collections::HashSet<String>,
    pub codex_week_resets: std::collections::HashSet<String>,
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

#[derive(Clone, Default)]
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
    /// Classifier results for this request only, indexed by RuleNeed.path.
    pub turns: HashMap<Vec<String>, Classification>,
}

pub struct Target<'a> {
    pub name: String,
    pub target: String,
    pub effort: String,
    pub root: Option<(&'a Group, &'a [Member])>,
}

fn decision_model(generation: &Generation, provider: &str, model: &str) -> bool {
    generation
        .catalog
        .listing(provider)
        .is_some_and(|l| l.decision(model).is_some())
}

impl Target<'_> {
    /// Mirror Expansion::provider before any balances are known. A cap can
    /// introduce a containing group even without an explicit fallback.
    pub(crate) fn reading_models(
        &self,
        generation: &Generation,
        identity: Option<&Identity>,
        direct_only: bool,
    ) -> HashMap<String, std::collections::HashSet<String>> {
        let groups = &generation.groups;
        let mut ids = HashMap::<String, std::collections::HashSet<String>>::new();
        let mut add = |p: &str, m: &str| {
            ids.entry(p.to_owned()).or_default().insert(m.to_owned());
        };
        let eligible =
            |p: &str, m: &str| !groups.model_disabled(p, m) && !decision_model(generation, p, m);
        let enabled = |m: &&Member| eligible(&m.provider, &m.model);
        if let Some((group, members)) = self.root {
            if identity.is_none_or(|key| key.allows_group(groups, group, members)) {
                // A grant for the root covers its members. Only nested groups
                // appear in `via`; the account checks still run per seat.
                for m in members.iter().filter(enabled) {
                    add(&m.provider, &m.model);
                }
            }
        } else if let Some((provider, model)) = groups.resolve(&self.target)
            && eligible(&provider, &model)
            && identity.is_none_or(|key| key.allows_model(groups, &provider, &model))
        {
            if !direct_only {
                let direct = format!("{provider}/{model}");
                for id in groups
                    .fallback_ids(&provider)
                    .into_iter()
                    .chain(groups.groups_after(&direct))
                {
                    if let Some((_, members)) = groups.find(&id) {
                        for m in members
                            .iter()
                            .filter(enabled)
                            .filter(|m| identity.is_none_or(|key| key.allows_member(groups, m)))
                        {
                            add(&m.provider, &m.model);
                        }
                    } else if let Some((p, m)) = groups.route(&id)
                        && eligible(&p, &m)
                        && identity.is_none_or(|key| key.allows_model(groups, &p, &m))
                    {
                        add(&p, &m);
                    }
                }
            }
            add(&provider, &model);
        }
        ids
    }
}

/// Resolve spelling and stand-ins without touching the scheduler or session.
/// This is internal discovery. Authorization still happens in plan.
pub fn resolve<'a>(
    generation: &'a Generation,
    directory: &Directory,
    ask: &Query<'_>,
) -> Result<Target<'a>, NoRoute> {
    if !Arc::ptr_eq(&generation.providers, &directory.source)
        || !Arc::ptr_eq(&generation.groups, &directory.groups)
    {
        return Err(explain::error(503, "provider snapshot unavailable"));
    }
    let (name, effort) = rules::name(generation, directory, ask)?;
    let groups = &generation.groups;
    let target = groups
        .group_for(&name)
        .or_else(|| groups.stand_in(&name).map(str::to_owned))
        .unwrap_or_else(|| name.clone());
    let root = groups.find(&target);
    Ok(Target {
        name,
        target,
        effort,
        root,
    })
}

/// A missing classification returns just the reached path. Fill view.turns
/// outside the scheduler lock and retry, even if Advance saw a new leader.
pub fn plan(
    generation: &Generation,
    scheduler: &mut Scheduler,
    view: &View<'_>,
    ask: &Query<'_>,
) -> Result<Plan, PlanError> {
    filtered(
        generation,
        scheduler,
        view,
        ask,
        Filter {
            eligible: &|_| true,
            writer: None,
            legacy_compact: false,
            direct_only: false,
            recover_credits: None,
        },
    )
}

const CREDITS_UNREAD: &str = "credits unread";
const CREDITS_AND_CAP: &str = "credits and usage cap";

fn credit_hold(detail: &str) -> bool {
    matches!(detail, "credits" | CREDITS_UNREAD | CREDITS_AND_CAP)
}

fn ordinary_cap(left: &[LeftOut]) -> bool {
    left.iter().any(|row| {
        row.reason == Skip::Capped && !matches!(row.detail.as_str(), "credits" | CREDITS_UNREAD)
    })
}

pub(crate) struct Filter<'a> {
    pub eligible: &'a dyn Fn(&Candidate) -> bool,
    pub writer: Option<&'a crate::codex::seals::Writer>,
    pub legacy_compact: bool,
    pub direct_only: bool,
    pub recover_credits: Option<&'a std::collections::HashSet<String>>,
}

pub(crate) fn filtered(
    generation: &Generation,
    scheduler: &mut Scheduler,
    view: &View<'_>,
    ask: &Query<'_>,
    filter: Filter<'_>,
) -> Result<Plan, PlanError> {
    let Target {
        name,
        target,
        effort,
        root,
    } = resolve(generation, view.directory, ask)?;
    let groups = &generation.groups;
    let facts = rules::facts(view, ask);
    let mut work = Expansion::new(generation, view, ask.protocol, facts);
    work.recover_credits = filter.recover_credits;
    work.pin = pin::Pin::new(ask.pin, generation, view);
    let mut result = Plan {
        asked_effort: effort,
        ..Default::default()
    };
    let (mode, routing) = if let Some((group, members)) = root {
        if filter.direct_only {
            return Err(explain::error(404, "no direct route for this model").into());
        }
        if view
            .identity
            .is_some_and(|who| !who.allows_group(groups, group, members))
        {
            return Err(explain::denied(false).into());
        }
        if members.is_empty() {
            return Err(explain::empty(generation, view, &name, group).into());
        }
        if members.iter().all(|m| work.decision(m)) {
            return Err(explain::decision(group, view).into());
        }
        result.scope = format!("group/{}", group.id);
        work.ruled = rules::active(group)
            || members
                .iter()
                .any(|m| m.via.iter().any(|g| rules::active(g)));
        bind(&mut work, &mut result, &group.affinity);
        work.add(scheduler, Some(group), members, false);
        (group.affinity.clone(), group.routing.clone())
    } else {
        let member = work.direct(&target, &name)?;
        if view
            .readings
            .unavailable_accounts
            .contains(&member.provider)
        {
            return Err(explain::unavailable_accounts().into());
        }
        result.scope = member.id.clone();
        let p = &view.directory.providers[&member.provider];
        let mode: String = expand::setting(p, "affinity");
        bind(&mut work, &mut result, &mode);
        if filter.legacy_compact || filter.direct_only {
            work.add(scheduler, None, std::slice::from_ref(&member), false);
        } else {
            work.provider(scheduler, &member, p);
        }
        (mode, expand::setting(p, "routing"))
    };
    work.finish(&mut result);
    let had_routes = !result.order.is_empty();
    result.order.retain(filter.eligible);
    result.unlisted.retain(filter.eligible);
    work.filter_owners(filter.eligible);
    if let Some(writer) = filter.writer
        && result.order.is_empty()
        && !work.has_deferred_reader()
    {
        restore_writer(&mut result, writer);
    }
    let removed_all = had_routes && result.order.is_empty();
    apply_affinity(&mut work, scheduler, &mut result, (&mode, &routing), root);
    if result.order.is_empty() {
        if removed_all {
            return Err(explain::error(400, "no compatible route for this input").into());
        }
        return Err(work.refusal(&name, result.left).into());
    }
    if let Some((group, members)) = root {
        rules::apply(&mut result, group, members, &work)?;
    }
    if let Some(pin) = &work.pin {
        pin.select(&work, &mut result, filter.eligible)?;
        if result.test_off {
            result.affinity = None;
            return Ok(result);
        }
    }
    rules::roomy(&mut result, &work);
    work.probe(&mut result);
    work.week_held(&mut result);
    if view.planning.mode == routes::Mode::Advance
        && let (Some((_, table)), Some(key), Some(decision)) =
            (view.session, result.routing_key, &mut result.affinity)
    {
        work.advance(scheduler, decision);
        table.commit(key, decision, &mut result.rules);
    }
    Ok(result)
}

// Unlisted peers in the same pool cannot take the writer's place.
fn restore_writer(result: &mut Plan, writer: &crate::codex::seals::Writer) {
    for c in result
        .unlisted
        .drain(..)
        .filter(|c| affinity::policy::same_vendor(c, &writer.key, &writer.model))
    {
        result.left.retain(|l| {
            l.reason != Skip::Unlisted || l.key != c.row.key || l.model != c.row.member.model
        });
        result.order.push(c);
    }
}

fn bind(work: &mut Expansion<'_>, result: &mut Plan, mode: &str) {
    let view = work.view;
    if let Some((session, table)) = view.session {
        let key = session.routing_key(
            view.identity.map_or("", |id| &id.key_id),
            &result.scope,
            work.ruled,
        );
        result.routing_key = Some(key);
        if mode == "strict" {
            work.owner = table.get(key, view.planning.now.as_millisecond());
        }
    }
}

fn apply_affinity(
    work: &mut Expansion<'_>,
    scheduler: &mut Scheduler,
    result: &mut Plan,
    (mode, routing): (&str, &str),
    root: Option<(&Group, &[Member])>,
) {
    let view = work.view;
    let (Some((session, table)), Some(key)) = (view.session, result.routing_key) else {
        return;
    };
    let now = view.planning.now.as_millisecond();
    work.strict(result);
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
    let decision = table.decide(key, policy, &result.order, (now, routes::Mode::Peek));
    work.retain_for_advance(decision.kept, &result.order);
    decision.apply(scheduler, &mut result.order);
    if decision.why == "strict" {
        result.unlisted.clear();
    }
    result.affinity = Some(decision);
}

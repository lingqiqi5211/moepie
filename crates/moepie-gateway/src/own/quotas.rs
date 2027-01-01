pub(super) mod cached;
pub(crate) mod peer;
mod renewal;
mod served;
pub(crate) use renewal::Meter;
pub(super) mod wallets;

use super::{Call, forbidden, held_error, models::Inventory, unavailable};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use moepie_core::{
    access::Identity,
    accounts::AccountKey,
    clock::Timestamp,
    quotas::{Card as QuotaCard, Failure},
};
use serde_json::{Value, json};
use std::{
    collections::{HashSet, VecDeque},
    sync::Mutex,
    time::Duration,
};
use tokio::time::Instant;

pub enum Read<'a> {
    Live,
    Kept,
    Cards,
    History {
        since: Timestamp,
        provider: &'a str,
        user: &'a str,
    },
}
/// Reader returns public quota objects only, never raw provider responses.
pub trait Source {
    fn read(&self, query: Read<'_>) -> Vec<Value>;
    fn scoped(&self, query: Read<'_>) -> Vec<ScopedCard> {
        self.read(query)
            .into_iter()
            .map(|value| ScopedCard::new(value, None))
            .collect()
    }
    fn remote(&self, provider: &str) -> bool;
    /// Extra card selectors (key pins, account plans) have no login inventory row.
    fn refresh_owners(&self, _provider: &str, _user: &str) -> Option<Vec<String>> {
        None
    }
    fn refresh(&self, provider: &str, user: &str);
}

/// Ownership is resolved against local configuration and stays off the wire.
pub struct ScopedCard {
    pub(super) value: Value,
    pub(super) owners: Option<Vec<String>>,
    // One key can own the reading even when visibility requires several keys.
    key_id: Option<String>,
}

impl ScopedCard {
    fn new(value: Value, owners: Option<Vec<String>>) -> Self {
        Self {
            value,
            owners,
            key_id: None,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Request {
    Cached,
    Live,
    Refresh,
    AfterQuota,
}

impl Request {
    pub fn forced(self) -> bool {
        matches!(self, Self::Refresh | Self::AfterQuota)
    }

    pub fn automatic(frame: &crate::live::Frame) -> Self {
        if frame.generation.settings.quota_reads_asked {
            Self::Cached
        } else {
            Self::Live
        }
    }
}

/// A successful reading declares whether this call sampled the vendor.
pub enum Reading {
    Cached(QuotaCard),
    Fresh(QuotaCard),
}
impl Reading {
    pub fn new(card: QuotaCard, fresh: bool) -> Self {
        if fresh {
            Self::Fresh(card)
        } else {
            Self::Cached(card)
        }
    }

    pub fn card_mut(&mut self) -> &mut QuotaCard {
        match self {
            Self::Cached(card) | Self::Fresh(card) => card,
        }
    }
}

pub type PlanRead<'a> =
    futures_util::future::BoxFuture<'a, Result<Vec<(String, QuotaCard)>, Failure>>;

/// A host returns normalized readings for an authorized local seat only.
pub trait Reader: Send + Sync {
    fn sample<'a>(
        &'a self,
        frame: &'a crate::live::Frame,
        account: &'a AccountKey,
        user: &'a str,
        mode: Request,
    ) -> futures_util::future::BoxFuture<'a, Result<Option<Reading>, Failure>>;

    fn sample_key<'a>(
        &'a self,
        _frame: &'a crate::live::Frame,
        _account: &'a AccountKey,
        _kind: moepie_core::quotas::key::Kind,
        _account_plan: bool,
    ) -> futures_util::future::BoxFuture<'a, Result<Option<QuotaCard>, Failure>> {
        Box::pin(async { Ok(None) })
    }

    fn sample_account_plan<'a>(
        &'a self,
        _frame: &'a crate::live::Frame,
        _account: &'a AccountKey,
        _user: &'a str,
    ) -> PlanRead<'a> {
        Box::pin(async { Ok(Vec::new()) })
    }
}
/// One per listener. No refresh extends an active claim. FIFO ties are
/// deterministic even when a bulk request claims thousands of cards.
#[derive(Default)]
pub struct Cooldown(Mutex<Claims>);
type Card = (String, String);
#[derive(Default)]
struct Claims {
    active: HashSet<Card>,
    order: VecDeque<(Instant, Card)>,
}
impl Claims {
    fn evict(&mut self) {
        if let Some((_, id)) = self.order.pop_front() {
            self.active.remove(&id);
        }
    }
}
impl Cooldown {
    pub(super) fn claim(&self, provider: &str, user: &str, now: Instant) -> bool {
        let mut c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        while c
            .order
            .front()
            .is_some_and(|(t, _)| now.saturating_duration_since(*t) >= Duration::from_secs(30))
        {
            c.evict();
        }
        let key = (provider.to_owned(), user.trim().to_lowercase());
        if c.active.contains(&key) {
            return false;
        }
        if c.active.len() >= 4096 {
            c.evict();
        }
        c.active.insert(key.clone());
        c.order.push_back((now, key));
        true
    }
}
const HELD: &str = "this gateway key cannot see those accounts, see GET /v1/magpie/limit";
pub(super) struct Scope<'a> {
    who: Option<&'a Identity>,
    inventory: &'a Inventory<'a>,
}
impl<'a> Scope<'a> {
    pub(super) fn local(inventory: &'a Inventory<'a>) -> Self {
        Self {
            who: None,
            inventory,
        }
    }

    pub(super) fn card(&self, id: &str, user: &str) -> bool {
        let Some(who) = self.who else { return true };
        self.models(who, id) && self.account(id, user)
    }
    fn models(&self, who: &Identity, id: &str) -> bool {
        let inv = self.inventory;
        let models = inv.catalog.models().iter().filter(|e| e.provider == id);
        let signed_in = inv.groups.catalog_of("").filter_map(|row| {
            (row.group.is_none() && row.entry.provider == id).then_some(row.entry)
        });
        let mut allowed = models.map(AsRef::as_ref).chain(signed_in).peekable();
        !id.is_empty()
            && allowed.peek().is_some()
            && allowed.all(|e| who.allows_model(inv.groups, id, &e.model.id))
    }
    fn account(&self, id: &str, user: &str) -> bool {
        let Some(who) = self.who else { return true };
        let inv = self.inventory;
        let accounts: Vec<_> = inv.accounts.iter().filter(|a| a.provider == id).collect();
        let single = user.trim().is_empty() && accounts.len() == 1;
        let mut matched = false;
        for a in accounts {
            if single || a.user.trim().to_lowercase() == user.trim().to_lowercase() {
                if !who.allows_account(id, a.id) {
                    return false;
                }
                matched = true;
            }
        }
        matched || who.allows_account(id, "")
    }
    pub(super) fn key(&self, provider: &str, owners: &[String]) -> bool {
        self.who.is_none_or(|who| {
            self.models(who, provider)
                && !owners.is_empty()
                && owners.iter().all(|id| who.allows_account(provider, id))
        })
    }
    fn visible(&self, row: &ScopedCard) -> bool {
        let id = field(&row.value, "provider");
        self.who.is_none()
            || field(&row.value, "from").is_empty()
                && match &row.owners {
                    Some(owners) => self.key(id, owners),
                    None => self.card(id, field(&row.value, "user")),
                }
    }
    pub(super) fn reply(
        &self,
        source: &dyn Source,
        query: Read<'_>,
        activity: Option<(&crate::Services, Timestamp)>,
    ) -> Response {
        let cards = matches!(query, Read::Cards);
        let history = matches!(query, Read::History { .. });
        let mut scoped = source.scoped(query);
        let had = !scoped.is_empty();
        scoped.retain(|row| self.visible(row));
        if cards && had && scoped.is_empty() {
            return held_error(HELD);
        }
        if !history && let Some((services, now)) = activity {
            served::stamp(&mut scoped, services, now, !cards);
        }
        let mut rows: Vec<_> = scoped
            .into_iter()
            .map(|mut row| {
                if self.who.is_some()
                    && row.owners.is_some()
                    && let Some(row) = row.value.as_object_mut()
                {
                    row.remove("seat");
                    row.remove("sharedBalance");
                }
                row.value
            })
            .collect();
        if self.who.is_some() {
            for row in &mut rows {
                if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
                    for win in windows.iter_mut().filter_map(Value::as_object_mut) {
                        for key in ["holds", "holdsWhy", "routed", "spend", "spendWhy"] {
                            win.remove(key);
                        }
                    }
                }
            }
        }
        Json(json!({"object":"list","data":rows})).into_response()
    }
}
fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
pub(super) fn authorize(call: Call<'_>) -> Result<Option<&Identity>, Box<Response>> {
    if !call.allowed() {
        return Err(Box::new(forbidden()));
    }
    let who = call.held();
    if who.is_some_and(|w| !w.quotas) {
        return Err(Box::new(held_error(HELD)));
    }
    Ok(who)
}
pub(super) fn scope<'a>(
    call: Call<'a>,
    inventory: &'a Inventory<'a>,
) -> Result<Scope<'a>, Box<Response>> {
    Ok(Scope {
        who: authorize(call)?,
        inventory,
    })
}
pub fn get(call: Call<'_>, inv: &Inventory<'_>, source: &dyn Source, now: Timestamp) -> Response {
    read(call, inv, source, now, None)
}

pub(super) fn read(
    call: Call<'_>,
    inv: &Inventory<'_>,
    source: &dyn Source,
    now: Timestamp,
    services: Option<&crate::Services>,
) -> Response {
    let scope = match scope(call, inv) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    if call.request.uri().path().ends_with('/') {
        return super::info::unknown();
    }
    let provider = call.query("provider");
    let user = call.query("user");
    let query = match call.request.uri().path().rsplit('/').next() {
        Some("history") => {
            let days = call
                .query("days")
                .parse::<f64>()
                .ok()
                .filter(|d| *d > 0. && *d <= 45.)
                .unwrap_or(45.);
            let Ok(since) = now.checked_sub(Duration::from_secs_f64(days * 86400.)) else {
                return unavailable();
            };
            Read::History {
                since,
                provider: &provider,
                user: &user,
            }
        }
        Some("cards") => Read::Cards,
        _ if call.query("kept") == "1" => Read::Kept,
        _ => Read::Live,
    };
    scope.reply(source, query, services.map(|s| (s, now)))
}
pub fn refresh(
    call: Call<'_>,
    inv: &Inventory<'_>,
    source: &dyn Source,
    now: Instant,
    gap: &Cooldown,
) -> Response {
    let scope = match scope(call, inv) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    if let Err(response) = prepare_refresh(call, &scope, source, now, gap) {
        return *response;
    }
    scope.reply(source, Read::Cards, None)
}

/// Separate the decision to read from the visibility of the previous snapshot.
/// No source may claim a cooldown or schedule work after a rejected request.
pub(super) fn prepare_refresh(
    call: Call<'_>,
    scope: &Scope<'_>,
    source: &dyn Source,
    now: Instant,
    gap: &Cooldown,
) -> Result<(), Box<Response>> {
    if call.request.uri().path().ends_with('/') {
        return Err(Box::new(super::info::unknown()));
    }
    let id = call.query("provider");
    let user = call.query("user");
    if id.contains('/') {
        return Err(Box::new(crate::error(
            StatusCode::BAD_REQUEST,
            "refresh local cards only",
        )));
    }
    if !id.is_empty() {
        let allowed = if scope.who.is_none() {
            true
        } else if let Some(owners) = source.refresh_owners(&id, &user) {
            scope.key(&id, &owners)
        } else {
            scope.card(&id, &user)
        };
        if !allowed || scope.who.is_some() && source.remote(&id) {
            return Err(Box::new(held_error(HELD)));
        }
        if source.remote(&id) {
            return Err(Box::new(crate::error(
                StatusCode::BAD_REQUEST,
                "refresh local cards only",
            )));
        }
    }
    if id.is_empty() && scope.who.is_none() {
        if gap.claim("", "", now) {
            source.refresh("", "")
        }
    } else if id.is_empty() {
        for row in source.scoped(Read::Cards) {
            let p = field(&row.value, "provider");
            let u = field(&row.value, "user");
            if !p.is_empty()
                && !p.contains('/')
                && field(&row.value, "from").is_empty()
                && scope.visible(&row)
                && !source.remote(p)
                && gap.claim(p, u, now)
            {
                source.refresh(p, u);
            }
        }
    } else {
        match refresh_user(scope.inventory, source, &id, &user) {
            Ok(Some(target)) if gap.claim(&id, &target, now) => source.refresh(&id, &target),
            Err(()) if scope.who.is_some() => return Err(Box::new(held_error(HELD))),
            _ => {}
        }
    }
    Ok(())
}

fn refresh_user(
    inv: &Inventory<'_>,
    source: &dyn Source,
    id: &str,
    user: &str,
) -> Result<Option<String>, ()> {
    use moepie_core::quotas::user_key;
    let wanted = user_key(user);
    let mut accounts = inv
        .accounts
        .iter()
        .filter(|account| account.provider == id)
        .peekable();
    if accounts.peek().is_some() {
        return Ok(
            (wanted.is_empty() || accounts.any(|account| user_key(account.user) == wanted))
                .then_some(wanted),
        );
    }
    let cards = source.read(Read::Cards);
    let mut matching = cards
        .iter()
        .filter(|row| field(row, "provider") == id)
        .peekable();
    if matching.peek().is_some() {
        let mut local = matching
            .filter(|row| field(row, "from").is_empty())
            .peekable();
        if local.peek().is_none() {
            return Err(());
        }
        return Ok(local
            .find(|row| wanted.is_empty() || user_key(field(row, "user")) == wanted)
            .map(|row| field(row, "user").to_owned()));
    }
    Ok(inv.catalog.listing(id).map(|_| String::new()))
}

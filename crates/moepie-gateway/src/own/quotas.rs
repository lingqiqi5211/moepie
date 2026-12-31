pub(super) mod cached;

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
    fn remote(&self, provider: &str) -> bool;
    fn refresh(&self, provider: &str, user: &str);
}

#[derive(Clone, Copy)]
pub enum Request {
    Cached,
    Live,
    Refresh,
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

/// A host returns normalized readings for an authorized local seat only.
pub trait Reader: Send + Sync {
    fn sample<'a>(
        &'a self,
        frame: &'a crate::live::Frame,
        account: &'a AccountKey,
        user: &'a str,
        mode: Request,
    ) -> futures_util::future::BoxFuture<'a, Result<Option<Reading>, Failure>>;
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
    fn claim(&self, provider: &str, user: &str, now: Instant) -> bool {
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
impl Scope<'_> {
    pub(super) fn card(&self, id: &str, user: &str) -> bool {
        let Some(who) = self.who else { return true };
        let inv = self.inventory;
        let models = inv.catalog.models().iter().filter(|e| e.provider == id);
        let signed_in = inv.groups.catalog_of("").filter_map(|row| {
            (row.group.is_none() && row.entry.provider == id).then_some(row.entry)
        });
        let mut allowed = models.map(AsRef::as_ref).chain(signed_in).peekable();
        if id.is_empty()
            || allowed.peek().is_none()
            || !allowed.all(|e| who.allows_model(inv.groups, id, &e.model.id))
        {
            return false;
        }
        self.account(id, user)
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
    fn visible(&self, row: &Value) -> bool {
        self.who.is_none()
            || (field(row, "from").is_empty()
                && self.card(field(row, "provider"), field(row, "user")))
    }
    pub(super) fn reply(&self, mut rows: Vec<Value>, cards: bool) -> Response {
        let had = !rows.is_empty();
        rows.retain(|v| self.visible(v));
        if cards && had && rows.is_empty() {
            return held_error(HELD);
        }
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
    let cards = matches!(query, Read::Cards);
    scope.reply(source.read(query), cards)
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
    if call.request.uri().path().ends_with('/') {
        return super::info::unknown();
    }
    let id = call.query("provider");
    let user = call.query("user");
    if id.contains('/') {
        return crate::error(StatusCode::BAD_REQUEST, "refresh local cards only");
    }
    if !id.is_empty() {
        if !scope.card(&id, &user) {
            return held_error(HELD);
        }
        if source.remote(&id) {
            return if scope.who.is_some() {
                held_error(HELD)
            } else {
                crate::error(StatusCode::BAD_REQUEST, "refresh local cards only")
            };
        }
    }
    if id.is_empty() && scope.who.is_none() {
        if gap.claim("", "", now) {
            source.refresh("", "")
        }
    } else if id.is_empty() {
        for row in source.read(Read::Cards) {
            let p = field(&row, "provider");
            let u = field(&row, "user");
            if !p.is_empty()
                && !p.contains('/')
                && field(&row, "from").is_empty()
                && scope.visible(&row)
                && !source.remote(p)
                && gap.claim(p, u, now)
            {
                source.refresh(p, u);
            }
        }
    } else {
        match refresh_user(inv, source, &id, &user) {
            Ok(Some(target)) if gap.claim(&id, &target, now) => source.refresh(&id, &target),
            Err(()) if scope.who.is_some() => return held_error(HELD),
            _ => {}
        }
    }
    scope.reply(source.read(Read::Cards), true)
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

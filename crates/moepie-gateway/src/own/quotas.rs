use super::{Call, forbidden, held_error, models::Inventory, unavailable};
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use moepie_core::{access::Identity, clock::Timestamp};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Mutex, time::Duration};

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
/// One per listener. Provider and case-folded user, retained for thirty
/// seconds. Saturation skips new refreshes and still serves cached cards.
#[derive(Default)]
pub struct Cooldown(Mutex<HashMap<(String, String), Timestamp>>);
impl Cooldown {
    fn claim(&self, provider: &str, user: &str, now: Timestamp) -> bool {
        let mut times = self.0.lock().unwrap_or_else(|e| e.into_inner());
        times.retain(|_, t| now.duration_since(*t).as_secs() < 30);
        let key = (provider.to_owned(), user.to_lowercase());
        if times.len() >= 4096 || times.contains_key(&key) {
            return false;
        }
        times.insert(key, now);
        true
    }
}
const HELD: &str = "this gateway key cannot see those accounts, see GET /v1/magpie/limit";
struct Scope<'a> {
    who: Option<&'a Identity>,
    inventory: &'a Inventory<'a>,
}
impl Scope<'_> {
    fn card(&self, id: &str, user: &str) -> bool {
        let Some(who) = self.who else { return true };
        let inv = self.inventory;
        let mut models = inv
            .catalog
            .models()
            .iter()
            .filter(|e| e.provider == id)
            .peekable();
        if id.is_empty()
            || models.peek().is_none()
            || !models.all(|e| who.allows_model(inv.groups, id, &e.model.id))
        {
            return false;
        }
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
    fn reply(&self, mut rows: Vec<Value>, cards: bool) -> Response {
        let had = !rows.is_empty();
        rows.retain(|v| self.visible(v));
        if cards && had && rows.is_empty() {
            return held_error(HELD);
        }
        if self.who.is_some() {
            for row in &mut rows {
                if let Some(windows) = row.get_mut("windows").and_then(Value::as_array_mut) {
                    for win in windows.iter_mut().filter_map(Value::as_object_mut) {
                        for key in ["holds", "holdsWhy", "spend", "spendWhy"] {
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
fn scope<'a>(call: Call<'a>, inventory: &'a Inventory<'a>) -> Result<Scope<'a>, Box<Response>> {
    if !call.allowed() {
        return Err(Box::new(forbidden()));
    }
    let who = call.held();
    if who.is_some_and(|w| !w.quotas) {
        return Err(Box::new(held_error(HELD)));
    }
    Ok(Scope { who, inventory })
}
pub fn get(call: Call<'_>, inv: &Inventory<'_>, source: &dyn Source, now: Timestamp) -> Response {
    let scope = match scope(call, inv) {
        Ok(s) => s,
        Err(r) => return *r,
    };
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
    now: Timestamp,
    gap: &Cooldown,
) -> Response {
    let scope = match scope(call, inv) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    let id = call.query("provider");
    let user = call.query("user");
    if id.contains('/') || source.remote(&id) {
        return crate::error(StatusCode::BAD_REQUEST, "refresh local cards only");
    }
    if !id.is_empty() && !scope.card(&id, &user) {
        return held_error(HELD);
    }
    if gap.claim(&id, &user, now) {
        if id.is_empty() && scope.who.is_some() {
            for row in source.read(Read::Cards).iter().filter(|v| scope.visible(v)) {
                let provider = field(row, "provider");
                if !provider.contains('/') && !source.remote(provider) {
                    source.refresh(provider, field(row, "user"))
                }
            }
        } else {
            source.refresh(&id, &user)
        }
    }
    scope.reply(source.read(Read::Cards), true)
}

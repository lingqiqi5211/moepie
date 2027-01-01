//! Local display of a directly configured peer's quota cache.
mod limits;
mod local;

use crate::live::Frame;
use futures_util::{StreamExt, future::BoxFuture, stream};
use moepie_core::{
    clock::Timestamp,
    providers::{Conversation, ProviderKey, ProviderSettings},
    quotas::{Card, key},
};
use reqwest::{Method, Request, Url, header};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Mutex, time::Duration};
use tokio::time::{Instant, timeout_at};

const CARDS: &str = "/v1/magpie/quotas/cards";
const LIMIT: &str = "/v1/magpie/limit";
const TTL: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(crate) struct Cache(Mutex<BTreeMap<String, Entry>>);
#[derive(Default)]
struct Entry {
    revision: String,
    started: Option<Instant>,
    reading: Vec<PeerCard>,
}
#[derive(Clone)]
struct PeerCard {
    card: Card,
    limit: Option<Value>,
}
impl PeerCard {
    fn report(self, now: Timestamp) -> Value {
        let mut value = self.card.report(now);
        if let Some(limit) = self.limit {
            value["gatewayKey"] = limit;
        }
        value
    }
}

impl Cache {
    pub(in crate::own) fn read<'a>(
        &'a self,
        frame: &'a Frame,
        now: Timestamp,
    ) -> BoxFuture<'a, Vec<Value>> {
        Box::pin(async move {
            self.readings(frame, now)
                .await
                .into_iter()
                .map(|row| row.report(now))
                .collect()
        })
    }

    pub(in crate::own) async fn alert_cards(&self, frame: &Frame, now: Timestamp) -> Vec<Card> {
        self.readings(frame, now)
            .await
            .into_iter()
            .map(|row| row.card)
            .collect()
    }

    fn readings<'a>(&'a self, frame: &'a Frame, now: Timestamp) -> BoxFuture<'a, Vec<PeerCard>> {
        Box::pin(async move {
            let requests: Vec<_> = frame
                .generation
                .providers
                .providers
                .iter()
                .filter(|p| active(frame, p, now))
                .flat_map(|p| {
                    let revision = p.revision();
                    p.enabled_keys(now).enumerate().flat_map(move |(i, k)| {
                        let rev = revision.clone();
                        [Some(LIMIT), (i == 0).then_some(CARDS)]
                            .into_iter()
                            .flatten()
                            .map(move |kind| Job {
                                p,
                                k,
                                kind,
                                revision: rev.clone(),
                                now,
                            })
                    })
                })
                .collect();
            let end = Instant::now() + Duration::from_secs(8);
            let mut futures: Vec<BoxFuture<'a, Vec<PeerCard>>> = Vec::with_capacity(requests.len());
            for job in requests {
                futures.push(Box::pin(job.read(self, frame, end, None)));
            }
            let mut cards: Vec<_> = stream::iter(futures)
                .buffered(4)
                .collect::<Vec<_>>()
                .await
                .into_iter()
                .flatten()
                .collect();
            cards.sort_by_key(|r| match r.card.kind.as_str() {
                "plan" => 1,
                "balance" => 2,
                _ => 0,
            });
            cards
        })
    }
}

fn active(frame: &Frame, p: &ProviderSettings, now: Timestamp) -> bool {
    p.is_remote()
        && p.enabled
        && !p.accounts.get("hidden").is_some_and(|v| v.get() == "true")
        && frame
            .generation
            .settings
            .provider_off_until
            .get(&p.id)
            .is_none_or(|at| *at <= now)
}

struct Job<'a> {
    p: &'a ProviderSettings,
    k: &'a ProviderKey,
    kind: &'static str,
    revision: String,
    now: Timestamp,
}

enum PeerError {
    Held,
    Refused,
    Unshared,
    Unsupported,
    Unavailable,
}
impl PeerError {
    fn message(&self) -> &'static str {
        match self {
            Self::Held => "remote quota access is restricted",
            Self::Refused => "remote gateway did not accept this key",
            Self::Unshared => "remote gateway is not shared",
            Self::Unsupported => "remote gateway does not share this reading",
            Self::Unavailable => "remote gateway reading unavailable",
        }
    }
}

impl Job<'_> {
    async fn read(
        self,
        cache: &Cache,
        frame: &Frame,
        end: Instant,
        refresh: Option<&[(&str, &str)]>,
    ) -> Vec<PeerCard> {
        let now = self.now;
        let slot = if self.kind == CARDS {
            self.p.id.clone()
        } else {
            format!("{}/{}", self.p.id, self.k.id)
        };
        let started = Instant::now();
        {
            let mut entries = cache.0.lock().unwrap_or_else(|e| e.into_inner());
            let r = entries.entry(slot.clone()).or_default();
            if r.revision != self.revision {
                *r = Entry {
                    revision: self.revision.clone(),
                    ..Entry::default()
                };
            }
            if refresh.is_none()
                && r.started
                    .is_some_and(|t| started.saturating_duration_since(t) < TTL)
            {
                return r.reading.clone();
            }
            r.started = Some(started);
        }
        let got = async {
            if self.kind == CARDS
                && let Some(query) = refresh
            {
                self.request(
                    frame,
                    (Method::POST, "/v1/magpie/quotas/refresh"),
                    query,
                    end,
                )
                .await?;
            }
            self.fetch(frame, now, end).await
        }
        .await;
        let mut entries = cache.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(r) = entries
            .get_mut(&slot)
            .filter(|r| r.revision == self.revision && r.started == Some(started))
        else {
            return Vec::new();
        };
        match got {
            Ok(cards) => r.reading = cards,
            Err(PeerError::Held) if self.kind == CARDS => r.reading.clear(),
            Err(reason) => {
                if matches!(reason, PeerError::Refused | PeerError::Unshared)
                    || r.reading.is_empty()
                    || r.reading.iter().all(|q| !q.card.error.is_empty())
                {
                    r.reading = vec![PeerCard {
                        card: self.failure(reason),
                        limit: None,
                    }];
                } else {
                    for q in &mut r.reading {
                        q.card.as_of = q.card.read_at.or(Some(now));
                    }
                }
            }
        }
        r.reading.clone()
    }

    async fn fetch(
        &self,
        frame: &Frame,
        now: Timestamp,
        end: Instant,
    ) -> Result<Vec<PeerCard>, PeerError> {
        let value = self
            .request(frame, (Method::GET, self.kind), &[], end)
            .await?;
        if self.kind == LIMIT {
            return limits::card(self, &value, now).map(|c| vec![c]);
        }
        let rows = value["data"].as_array().ok_or(PeerError::Unavailable)?;
        if rows.is_empty() {
            return Ok(vec![PeerCard {
                card: self.base("nothing read on that gateway yet"),
                limit: None,
            }]);
        }
        Ok(rows
            .iter()
            .take(8192)
            .filter_map(|row| self.card(row, now))
            .collect())
    }

    async fn request(
        &self,
        frame: &Frame,
        (method, path): (Method, &str),
        query: &[(&str, &str)],
        end: Instant,
    ) -> Result<Value, PeerError> {
        let network = frame.network.as_ref().ok_or(PeerError::Unavailable)?;
        let root = self
            .p
            .endpoints
            .anthropic
            .as_deref()
            .ok_or(PeerError::Unavailable)?;
        let mut url = Url::parse(&format!("{}{path}", root.trim_end_matches('/')))
            .map_err(|_| PeerError::Unavailable)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().copied());
        }
        let mut request = Request::new(method, url);
        request.headers_mut().insert(
            header::ACCEPT,
            header::HeaderValue::from_static("application/json"),
        );
        self.p
            .prepare_remote(&mut request, Some(self.k), Conversation::default())
            .map_err(|_| PeerError::Unavailable)?;
        timeout_at(end, async {
            let resp = network
                .send_fixed(request, self.p.proxy_for(self.k), end)
                .await
                .map_err(|_| PeerError::Unavailable)?;
            json_body(resp).await
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }

    fn card(&self, row: &Value, now: Timestamp) -> Option<PeerCard> {
        let mut card: Card = serde_json::from_value(row.clone()).ok()?;
        if !local::card_id(&card.provider)
            || !key::public_label(self.p, &card.provider)
            || !card.from.is_empty()
            || card.gateway_key
        {
            return None;
        }
        card.provider = format!("{}/{}", self.p.id, card.provider);
        card.name = format!("{} · {}", card.name, self.p.name);
        card.from.clone_from(&self.p.name);
        card.read_at = card.read_at.filter(|at| *at <= now).or(Some(now));
        // A peer reading can be cached locally, but its answers belong to that peer.
        card.last_served_at = None;
        card.resets = None;
        card.resets_used.clear();
        card.checkins = false;
        card.checkin = None;
        card.checkin_by.clear();
        card.checkin_off = false;
        if !card.error.is_empty() {
            card.error = "remote quota reading unavailable".into();
        }
        for w in &mut card.windows {
            w.holds = None;
            w.spend = None;
            w.routed = None;
            w.holds_why.clear();
            w.spend_why.clear();
        }
        for user in [
            &mut card.user,
            &mut card.alias,
            &mut card.shared_balance,
            &mut card.seat,
        ] {
            if !key::public_label(self.p, user) {
                user.clear();
            }
        }
        key::scrub_card(self.p, &mut card);
        Some(PeerCard { card, limit: None })
    }

    fn base(&self, error: &str) -> Card {
        Card {
            provider: self.p.id.clone(),
            name: self.p.name.clone(),
            from: self.p.name.clone(),
            kind: "subscription".into(),
            icon: "magpie".into(),
            error: error.into(),
            ..Card::default()
        }
    }
    fn failure(&self, reason: PeerError) -> Card {
        let mut card = self.base(reason.message());
        if self.kind == LIMIT {
            limits::name(self, &mut card);
        }
        card
    }
}

async fn json_body(mut response: reqwest::Response) -> Result<Value, PeerError> {
    let status = response.status().as_u16();
    match status {
        401 => return Err(PeerError::Refused),
        404 | 405 => return Err(PeerError::Unsupported),
        403 | 200..=299 => (),
        _ => return Err(PeerError::Unavailable),
    }
    let cap = if status == 403 { 16 * 1024 } else { 8 << 20 };
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| PeerError::Unavailable)? {
        if body.len() + chunk.len() > cap {
            return Err(PeerError::Unavailable);
        }
        body.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&body).map_err(|_| PeerError::Unavailable)?;
    if status == 403 {
        return Err(if value["error"]["code"] == "gateway_key_held" {
            PeerError::Held
        } else {
            PeerError::Unshared
        });
    }
    Ok(value)
}

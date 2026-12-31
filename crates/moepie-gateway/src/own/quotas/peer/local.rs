use super::{CARDS, Cache, Job, LIMIT, PeerCard, active};
use crate::{Gateway, live::Frame};
use futures_util::{StreamExt, future::BoxFuture, stream};
use moepie_core::{
    clock::Timestamp,
    providers::ProviderSettings,
    quotas::{Point, key},
};
use reqwest::Method;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

impl Gateway {
    /// Refresh a directly configured peer from the trusted local process.
    /// `provider` is the peer id or a namespaced id from one of its cards.
    pub async fn local_peer_quota_refresh(&self, provider: &str, user: &str) -> Vec<Value> {
        let gateway = self.clone();
        let Ok(frame) = tokio::task::spawn_blocking(move || gateway.pin()).await else {
            return Vec::new();
        };
        let services = self.services();
        let rows = services
            .peer_quotas
            .refresh(&frame, services.clock.now(), provider, user)
            .await;
        self.current_peer_quota_rows(frame, rows).await
    }

    /// Read histories held by directly configured peers from the trusted local process.
    pub async fn local_peer_quota_history(&self, days: &str) -> Vec<Value> {
        let gateway = self.clone();
        let Ok(frame) = tokio::task::spawn_blocking(move || gateway.pin()).await else {
            return Vec::new();
        };
        let rows = histories(&frame, self.services().clock.now(), days).await;
        self.current_peer_quota_rows(frame, rows).await
    }

    async fn current_peer_quota_rows(&self, frame: Arc<Frame>, rows: Vec<Value>) -> Vec<Value> {
        let gateway = self.clone();
        let Ok(active) = tokio::task::spawn_blocking(move || gateway.pin()).await else {
            return Vec::new();
        };
        if Arc::ptr_eq(&frame.generation, &active.generation) {
            rows
        } else {
            Vec::new()
        }
    }
}

impl Cache {
    async fn refresh(&self, frame: &Frame, now: Timestamp, id: &str, user: &str) -> Vec<Value> {
        let (provider, card) = id.split_once('/').unwrap_or((id, ""));
        let Some(p) = frame
            .generation
            .providers
            .get(provider)
            .filter(|p| active(frame, p, now))
        else {
            return Vec::new();
        };
        let end = Instant::now() + Duration::from_secs(8);
        let revision = p.revision();
        let mut query = Vec::new();
        let mut tasks: Vec<BoxFuture<'_, Vec<PeerCard>>> = Vec::new();
        if card == "~keys" {
            for k in p.enabled_keys(now) {
                let owner = key::key_owner(p, k, now);
                if owner.selects(user)
                    || (!user.is_empty() && user == crate::own::accounts::pin(provider, &owner.key))
                {
                    let job = Job {
                        p,
                        k,
                        kind: LIMIT,
                        revision: revision.clone(),
                        now,
                    };
                    tasks.push(Box::pin(job.read(self, frame, end, Some(&[]))));
                }
            }
        } else if let Some(k) = p.enabled_keys(now).next() {
            if !card.is_empty() {
                if !card_id(card) || !key::public_label(p, card) || !key::public_label(p, user) {
                    return Vec::new();
                }
                query.push(("provider", card));
                if !user.is_empty() {
                    let cached = self.0.lock().unwrap_or_else(|e| e.into_inner());
                    let seen = cached
                        .get(provider)
                        .filter(|entry| entry.revision == revision)
                        .is_some_and(|entry| {
                            entry
                                .reading
                                .iter()
                                .any(|r| r.card.provider == id && r.card.user == user)
                        });
                    if !seen {
                        return Vec::new();
                    }
                    query.push(("user", user));
                }
            }
            let job = Job {
                p,
                k,
                kind: CARDS,
                revision,
                now,
            };
            tasks.push(Box::pin(job.read(self, frame, end, Some(&query))));
        }
        stream::iter(tasks)
            .buffered(4)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .flatten()
            .map(|card| card.report(now))
            .collect()
    }
}

async fn histories(frame: &Frame, now: Timestamp, days: &str) -> Vec<Value> {
    let days = days
        .parse::<f64>()
        .ok()
        .filter(|n| *n > 0. && *n <= 45.)
        .unwrap_or(45.)
        .to_string();
    let end = Instant::now() + Duration::from_secs(8);
    let mut tasks: Vec<BoxFuture<'_, Vec<Value>>> = Vec::new();
    for p in frame
        .generation
        .providers
        .providers
        .iter()
        .filter(|p| active(frame, p, now))
    {
        let Some(k) = p.enabled_keys(now).next() else {
            continue;
        };
        let job = Job {
            p,
            k,
            kind: CARDS,
            revision: String::new(),
            now,
        };
        let days = &days;
        tasks.push(Box::pin(async move {
            let value = job
                .request(
                    frame,
                    (Method::GET, "/v1/magpie/quotas/history"),
                    &[("days", days)],
                    end,
                )
                .await
                .unwrap_or_default();
            value["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| history(p, row))
                .collect()
        }));
    }
    stream::iter(tasks)
        .buffered(4)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .flatten()
        .collect()
}

fn history(p: &ProviderSettings, row: &Value) -> Option<Value> {
    let id = row["provider"].as_str()?;
    if !card_id(id) || !key::public_label(p, id) {
        return None;
    }
    let user = row["user"]
        .as_str()
        .filter(|name| key::public_label(p, name))
        .unwrap_or_default();
    let lines: Vec<_> = row["lines"]
        .as_array()?
        .iter()
        .filter_map(|line| {
            let name = line["name"]
                .as_str()
                .filter(|name| key::public_label(p, name))?;
            let points: Vec<Point> = line["points"]
                .as_array()?
                .iter()
                .filter_map(|v| {
                    let point: Point = serde_json::from_value(v.clone()).ok()?;
                    (point.left.abs() <= 1e100 && point.limit.abs() <= 1e100).then_some(point)
                })
                .collect();
            (!points.is_empty()).then(|| json!({"name":name,"points":points}))
        })
        .collect();
    (!lines.is_empty())
        .then(|| json!({"provider":format!("{}/{id}",p.id),"user":user,"lines":lines}))
}

pub(super) fn card_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

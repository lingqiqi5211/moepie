use super::{AccountKey, Card, Failure, Frame, Host, keys, stepfun};
use moepie_core::{
    clock::Timestamp,
    providers::ProviderSettings,
    quotas::{
        key::{
            self,
            account::{Source, Vendor},
        },
        user_key,
    },
};
use reqwest::Request;
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::time::{Instant, timeout_at};

pub(super) async fn read(
    host: &Host,
    frame: &Frame,
    account: &AccountKey,
    user: &str,
) -> Result<Vec<(String, Card)>, Failure> {
    let live = || Arc::ptr_eq(&host.runtime.pin().generation, &frame.generation);
    let Some(p) = frame
        .generation
        .providers
        .get(&account.provider)
        .filter(|p| p.enabled && live())
    else {
        return Ok(Vec::new());
    };
    let Some(source) = Source::of(p).filter(|src| src.cache_id() == account.id) else {
        return Ok(Vec::new());
    };
    let now = host.runtime.clock.now();
    let end = Instant::now() + Duration::from_secs(8);
    let result = if source.vendor == Vendor::Stepfun {
        stepfun::read(host, frame, p, end)
            .await
            .map(|r| r.into_iter().map(|card| (source.tag(), card)).collect())
    } else if source.missing() {
        Ok(vec![(
            source.tag(),
            Card {
                needs_access_key: true,
                plan: source.name().into(),
                access_sku: source.name().into(),
                ..Card::default()
            },
        )])
    } else {
        let call = Read { frame, p, end, now };
        let body = call.send(source.request(now, None)?).await?;
        if source.vendor == Vendor::Tencent {
            call.tencent(&source, &body, user).await
        } else {
            source
                .ark_card(&body)
                .map(|card| vec![(source.tag(), card)])
        }
    };
    if !live() {
        return Ok(Vec::new());
    }
    result.map(|mut rows| {
        for (_, card) in &mut rows {
            card.name.clone_from(&p.name);
            card.icon = keys::icon(p);
            card.kind = "plan".into();
            card.read_at = Some(host.runtime.clock.now());
            key::scrub_card(p, card);
        }
        rows
    })
}

struct Read<'a> {
    frame: &'a Frame,
    p: &'a ProviderSettings,
    end: Instant,
    now: Timestamp,
}
impl Read<'_> {
    async fn send(&self, request: Request) -> Result<Value, Failure> {
        let network = self.frame.network.as_ref().ok_or(Failure::Temporary)?;
        timeout_at(self.end, async {
            let response = network
                .send_fixed(request, self.p.proxy.as_deref(), self.end)
                .await
                .map_err(|_| Failure::Temporary)?;
            keys::json(response).await
        })
        .await
        .unwrap_or(Err(Failure::Temporary))
    }
    async fn tencent(
        &self,
        source: &Source,
        list: &Value,
        user: &str,
    ) -> Result<Vec<(String, Card)>, Failure> {
        let teams = source.teams(list)?;
        let many = teams.len() > 1;
        let wanted = user_key(user);
        let mut cards = Vec::new();
        for team in teams {
            if !wanted.is_empty() {
                let name = team.row["Name"].as_str().unwrap_or_default().trim();
                if !many || wanted != user_key(if name.is_empty() { &team.id } else { name }) {
                    continue;
                }
            }
            let detail = if Instant::now() < self.end {
                self.send(source.request(self.now, Some(&team.id))?)
                    .await
                    .ok()
            } else {
                None
            };
            if let Ok(card) = source.team_card(&team, detail.as_ref(), many, self.now) {
                cards.push((source.team_tag(&team.id), card));
            }
        }
        if cards.is_empty() && wanted.is_empty() {
            Err(Failure::Unavailable)
        } else {
            Ok(cards)
        }
    }
}

#[cfg(test)]
#[path = "../../../../../tests/unit-rust/tests/assembly/commandcode_quota.rs"]
mod tests;

use super::{AccountKey, Card, Failure, Frame, Host, stepfun};
use moepie_core::{
    clock::{Clock, Timestamp},
    providers::{ProviderKey, ProviderSettings},
    quotas::key::{CommandPlan, Kind, Source, key_tag},
};
use moepie_gateway::live::Network;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{Instant, timeout_at};

pub(super) async fn read(
    host: &Host,
    frame: &Frame,
    seat: &AccountKey,
    kind: Kind,
    account_plan: bool,
) -> Result<Option<Card>, Failure> {
    let live = || Arc::ptr_eq(&host.runtime.pin().generation, &frame.generation);
    if !live() {
        return Ok(None);
    }
    let Some(p) = frame
        .generation
        .providers
        .get(&seat.provider)
        .filter(|p| p.enabled && !p.is_remote() && !p.account_only)
    else {
        return Ok(None);
    };
    let now = host.runtime.clock.now();
    let Some(key) = p.enabled_keys(now).find(|key| key.id == seat.id) else {
        return Ok(None);
    };
    let Some(source) = Source::of(p, key, kind)? else {
        return Ok(None);
    };
    let Some(network) = &frame.network else {
        return Err(Failure::Temporary);
    };
    let request = source.request.try_clone().ok_or(Failure::Unavailable)?;
    let deadline = Instant::now() + Duration::from_secs(8);
    let proxy = p.proxy_for(key);
    let network = network.as_ref();
    let mut partial = false;
    let mut result = match fetch(network, request, proxy, deadline).await {
        Ok(value) => {
            partial = source.stepfun_partial(&value);
            let mut parsed = source.parse(&value);
            if live()
                && let Ok(Some(card)) = &mut parsed
                && let Some(req) = source.command_subscription(&value)
            {
                let clock = host.runtime.clock.as_ref();
                let plan = host
                    .command_plans
                    .get(seat, key, clock, async {
                        let body = fetch(network, req, proxy, deadline).await.ok()?;
                        if !live() {
                            return None;
                        }
                        CommandPlan::read(&body)
                    })
                    .await;
                plan.supplement(card, &value["credits"], clock.now());
            }
            parsed
        }
        Err(err) => Err(err),
    };
    if live() && source.is_glm() && matches!(result, Ok(None) | Err(Failure::Unavailable)) {
        for request in source.glm_team_requests(p) {
            let found = fetch(network, request, proxy, deadline)
                .await
                .ok()
                .and_then(|value| source.parse(&value).ok().flatten());
            if let Some(mut card) = found {
                card.plan = "GLM Coding Team".into();
                result = Ok(Some(card));
                break;
            }
            if !live() {
                break;
            }
        }
    }
    if live() && account_plan && source.is_stepfun() && (result.is_err() || partial) {
        match stepfun::read(host, frame, p, deadline).await {
            Ok(Some(card)) => result = Ok(Some(card)),
            Err(reason) => result = Err(reason),
            Ok(None) => (),
        }
    }
    if !live() {
        return Ok(None);
    }
    result.map(|card| {
        card.map(|mut card| {
            card.name.clone_from(&p.name);
            card.icon = icon(p);
            card.kind = kind.name().into();
            card.read_at = Some(host.runtime.clock.now());
            moepie_core::quotas::key::scrub_card(p, &mut card);
            card
        })
    })
}

async fn fetch(
    network: &dyn Network,
    request: reqwest::Request,
    proxy: Option<&str>,
    deadline: Instant,
) -> Result<Value, Failure> {
    timeout_at(deadline, async {
        let response = network
            .send_fixed(request, proxy, deadline)
            .await
            .map_err(|_| Failure::Temporary)?;
        json(response).await
    })
    .await
    .unwrap_or(Err(Failure::Temporary))
}

/// The store already serializes plan reads per seat and generation. Cache only
/// successful subscription lookups, including an explicit cancellation.
#[derive(Default)]
pub(in crate::gateway) struct CommandPlans(Mutex<HashMap<AccountKey, Seen>>);

struct Seen {
    tag: String,
    at: Timestamp,
    plan: CommandPlan,
}

impl CommandPlans {
    async fn get(
        &self,
        seat: &AccountKey,
        key: &ProviderKey,
        clock: &dyn Clock,
        fetch: impl Future<Output = Option<CommandPlan>>,
    ) -> CommandPlan {
        let tag = key_tag(Kind::Plan, key);
        let now = clock.now();
        let previous = {
            let cache = self.0.lock().unwrap();
            let seen = cache.get(seat).filter(|s| s.tag == tag);
            if let Some(last) = seen
                && (0..600_000).contains(&(now.as_millisecond() - last.at.as_millisecond()))
            {
                return last.plan;
            }
            seen.map(|s| s.plan).unwrap_or_default()
        };
        let Some(plan) = fetch.await else {
            return previous;
        };
        self.0.lock().unwrap().insert(
            seat.clone(),
            Seen {
                tag,
                at: clock.now(),
                plan,
            },
        );
        plan
    }
}

pub(super) async fn json(mut response: reqwest::Response) -> Result<Value, Failure> {
    let status = response.status();
    if !status.is_success() {
        return Err(Failure::http(status.as_u16()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Temporary)? {
        if body.len() + chunk.len() > 1 << 20 {
            return Err(Failure::Unavailable);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| Failure::Unavailable)
}

pub(super) fn icon(p: &ProviderSettings) -> String {
    p.display
        .get("icon")
        .and_then(|icon| serde_json::from_str(icon.get()).ok())
        .unwrap_or_default()
}

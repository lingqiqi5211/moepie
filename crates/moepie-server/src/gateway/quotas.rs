mod account_plan;
mod keys;
pub(super) mod ledger;
mod plugin;
mod stepfun;

use super::{Runtime, codex, copilot, google};
use moepie_core::{
    accounts::{AccountKey, claude},
    allowance,
    logins::Error,
    quotas::{Card, Failure, Window},
};
use moepie_gateway::{
    live::Frame,
    own::quotas::{PlanRead, Reader, Reading, Request},
};
use std::{future::Future, pin::Pin, sync::Arc};

pub(super) struct Host {
    pub runtime: Arc<Runtime>,
    pub codex: Option<Arc<codex::Host>>,
    pub stepfun: tokio::sync::Mutex<()>,
    pub command_plans: keys::CommandPlans,
}

impl Reader for Host {
    fn sample<'a>(
        &'a self,
        frame: &'a Frame,
        account: &'a AccountKey,
        user: &'a str,
        mode: Request,
    ) -> Pin<Box<dyn Future<Output = Result<Option<Reading>, Failure>> + Send + 'a>> {
        Box::pin(self.read(frame, account, user, mode))
    }

    fn sample_key<'a>(
        &'a self,
        frame: &'a Frame,
        account: &'a AccountKey,
        kind: moepie_core::quotas::key::Kind,
        account_plan: bool,
    ) -> Pin<Box<dyn Future<Output = Result<Option<Card>, Failure>> + Send + 'a>> {
        Box::pin(keys::read(self, frame, account, kind, account_plan))
    }

    fn sample_account_plan<'a>(
        &'a self,
        frame: &'a Frame,
        account: &'a AccountKey,
        user: &'a str,
    ) -> PlanRead<'a> {
        Box::pin(account_plan::read(self, frame, account, user))
    }
}

impl Host {
    async fn read(
        &self,
        frame: &Frame,
        key: &AccountKey,
        user: &str,
        mode: Request,
    ) -> Result<Option<Reading>, Failure> {
        let runtime = &self.runtime;
        if matches!(mode, Request::AfterQuota) {
            let runtime = runtime.clone();
            tokio::task::spawn_blocking(move || runtime.poll())
                .await
                .map_err(|_| Failure::Temporary)?
                .map_err(|_| Failure::Temporary)?;
        }
        let active = runtime.pin();
        if !Arc::ptr_eq(&active.generation, &frame.generation) {
            return Ok(None);
        }
        let Some(provider) = frame.generation.providers.get(&key.provider) else {
            return Ok(None);
        };
        let result =
            if let Some(directory) = frame.plugins.as_ref().filter(|p| p.owns(&key.provider)) {
                if matches!(mode, Request::Cached) {
                    Ok(None)
                } else {
                    plugin::read(runtime, directory, provider, key, user)
                        .await
                        .map(|reading| reading.map(Reading::Fresh))
                }
            } else if google::owns(&key.provider) {
                google::usage(runtime, &frame.generation, key, user, mode)
                    .await
                    .map(|reading| reading.map(google_card))
                    .map_err(login_failure)
            } else if key.provider == claude::ID {
                claude_card(runtime, &active, frame, key, mode).await
            } else if key.provider == moepie_core::accounts::copilot::ID {
                copilot::Host::usage(
                    runtime,
                    &frame.generation,
                    key.clone(),
                    user.to_owned(),
                    mode,
                )
                .await
                .map(|reading| {
                    reading.map(|r| {
                        Reading::new(
                            Card {
                                windows: r.windows.into_iter().map(allowance_window).collect(),
                                read_at: Some(r.observed_at),
                                plan: r.plan,
                                access_sku: r.access_sku,
                                ..Card::default()
                            },
                            r.sampled,
                        )
                    })
                })
            } else if let Some(host) = self
                .codex
                .as_ref()
                .filter(|_| key.provider == moepie_core::accounts::codex::ID)
            {
                host.quota_card(frame, key, user, mode).await
            } else {
                Ok(None)
            };
        if !Arc::ptr_eq(&runtime.pin().generation, &frame.generation)
            || matches!(mode, Request::Cached) && result.is_err()
        {
            return Ok(None);
        }
        Ok(result?.map(|mut reading| {
            let card = reading.card_mut();
            card.name.clone_from(&provider.name);
            card.icon = provider
                .display
                .get("icon")
                .and_then(|icon| serde_json::from_str(icon.get()).ok())
                .unwrap_or_default();
            card.kind = "subscription".into();
            reading
        }))
    }
}

pub(super) fn login_failure(error: Error) -> Failure {
    match error {
        Error::Refused | Error::Expired => Failure::Unauthorized,
        Error::Timeout | Error::Network | Error::Storage | Error::Busy => Failure::Temporary,
        _ => Failure::Unavailable,
    }
}

fn google_card(reading: google::Reading) -> Reading {
    Reading::new(
        Card {
            windows: reading
                .windows
                .into_iter()
                .map(|win| Window {
                    name: win.name,
                    used: (1.0 - win.remaining) * 100.0,
                    pool: win.pool,
                    models: win.models.into_iter().collect(),
                    span: win.span,
                    resets_at: win.resets,
                    ..Window::default()
                })
                .collect(),
            read_at: Some(reading.observed_at),
            plan: reading.plan,
            ..Card::default()
        },
        reading.sampled,
    )
}

async fn claude_card(
    runtime: &Runtime,
    active: &crate::live::Frame,
    frame: &Frame,
    key: &AccountKey,
    mode: Request,
) -> Result<Option<Reading>, Failure> {
    use claude::usage::UsageError;
    let reading = if matches!(mode, Request::Cached) {
        let Some((accounts, subscriptions)) =
            runtime.claude_accounts().zip(frame.subscriptions.as_ref())
        else {
            return Ok(None);
        };
        let (_, snapshot) = subscriptions.pinned(&frame.generation, runtime.clock.now());
        let Some(snapshot) = snapshot else {
            return Ok(None);
        };
        let Some(reading) = accounts
            .cached_usage()
            .readings(&snapshot)
            .into_iter()
            .find_map(|(observed, reading)| (observed == *key).then_some(reading))
        else {
            return Ok(None);
        };
        reading
    } else {
        crate::signin::claude::read_pinned_usage(runtime, active, key, runtime.zone())
            .await
            .map_err(|error| match error {
                UsageError::Denied => Failure::Unauthorized,
                UsageError::Temporary => Failure::Temporary,
                UsageError::Invalid => Failure::Unavailable,
            })?
    };
    Ok(Some(Reading::new(
        Card {
            windows: reading
                .windows
                .into_iter()
                .map(|w| Window {
                    name: w.name,
                    model: w.model,
                    used: w.used,
                    span: w.span,
                    resets_at: w.resets_at,
                    not_read_since: w.not_read_since,
                    display: w.display.unwrap_or_default().into(),
                    text: w.display.is_some(),
                    ..Window::default()
                })
                .collect(),
            read_at: Some(reading.sampled),
            as_of: reading.kept.then_some(reading.sampled),
            ephemeral: reading.kept,
            ..Card::default()
        },
        !matches!(mode, Request::Cached) && !reading.kept,
    )))
}

pub(super) fn allowance_window(w: allowance::Window) -> Window {
    let l = w.limit;
    Window {
        name: l.name,
        unlimited: w.unlimited,
        display: if w.unlimited {
            "Unlimited".into()
        } else {
            String::new()
        },
        model: l.model,
        used: l.used,
        amount: l.amount,
        limit: l.of,
        unit: l.unit,
        span: l.span,
        resets_at: l.resets,
        reset_secs: w.reset_secs,
        runs_out_at: l.runs_out,
        credits: l.credits,
        balance: l.balance,
        aside: w.aside,
        text: w.text,
        ..Window::default()
    }
}

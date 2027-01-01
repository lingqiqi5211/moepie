//! Dispatch each admitted account operation to the host that owns the seat.
use super::*;
use crate::gateway::{current_readings, google};
use moepie_core::{accounts::codex::ID as CODEX, allowance::Limit};
use moepie_gateway::{
    codex::host::{Catalog, Checkout, Refresh as SignError},
    live::{Accounts, ReadingScope},
    plan::Readings,
};
use std::{future::Future, pin::Pin};

type Work<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

impl Host {
    async fn observe(
        &self,
        frame: &Frame,
        now: Timestamp,
        scope: ReadingScope<'_>,
    ) -> Option<Readings> {
        let Some(subscriptions) = &frame.subscriptions else {
            return frame.subscription_readings(now);
        };
        let (mut readings, snapshot) = subscriptions.pinned(&frame.generation, now);
        google::readings(&self.runtime, frame, &mut readings, &self.google, scope);
        let pools = readings.accounts.clone();
        let codex = async {
            match self.codex.as_ref().filter(|_| scope.wants(CODEX)) {
                Some(host) => host.supplement(frame, readings, snapshot, scope).await,
                None => readings,
            }
        };
        let Some(rows) = pools.get(ID).filter(|_| scope.wants(ID)) else {
            return Some(codex.await);
        };

        // Both waits spend the same routing budget. Only the Codex pool can
        // change during its refresh, so Copilot row indices remain pinned.
        let mode = QuotaRequest::automatic(frame);
        let mut samples = Vec::new();
        let copilot = async {
            for (index, row) in rows
                .iter()
                .enumerate()
                .filter(|(_, row)| !row.disabled && scope.allows_account(ID, &row.id))
            {
                let key = AccountKey {
                    provider: ID.into(),
                    id: row.id.clone(),
                };
                if let Ok(Some(usage)) = Self::usage(
                    &self.runtime,
                    &frame.generation,
                    key,
                    row.user.clone(),
                    mode,
                )
                .await
                {
                    samples.push((index, usage));
                }
            }
        };
        let (mut readings, _) = tokio::join!(
            codex,
            tokio::time::timeout(Duration::from_millis(750), copilot),
        );
        drop(pools);
        if !samples.is_empty()
            && let Some(rows) = readings.accounts.get_mut(ID)
        {
            for (index, usage) in samples {
                let row = &mut rows[index];
                if !usage.plan.is_empty() {
                    row.plan = usage.plan;
                }
                readings
                    .allowances
                    .insert(format!("{ID}@{}", row.id.to_lowercase()), usage.allowance);
            }
        }
        Some(readings)
    }
}

impl Accounts for Host {
    fn readings<'a>(
        &'a self,
        generation: &'a Generation,
        now: Timestamp,
    ) -> Work<'a, Option<Readings>> {
        Box::pin(async move { current_readings(&self.runtime, generation, now) })
    }

    fn frame_readings<'a>(
        &'a self,
        frame: &'a Frame,
        now: Timestamp,
    ) -> Work<'a, Option<Readings>> {
        Box::pin(self.observe(frame, now, ReadingScope::default()))
    }

    fn route_readings<'a>(
        &'a self,
        frame: &'a Frame,
        now: Timestamp,
        scope: ReadingScope<'a>,
    ) -> Work<'a, Option<Readings>> {
        Box::pin(self.observe(frame, now, scope))
    }

    fn sign<'a>(
        &'a self,
        frame: &'a Frame,
        candidate: &'a Candidate,
        now: Timestamp,
        test_off: bool,
    ) -> Work<'a, Result<Signed, SignError>> {
        Box::pin(async move {
            if google::owns(&candidate.provider.id) {
                return google::sign(&self.runtime, &self.renewals, frame, candidate, test_off)
                    .await
                    .map_err(sign_error);
            }
            if candidate.provider.id != ID {
                return match &self.codex {
                    Some(host) => host.sign(frame, candidate, now, test_off).await,
                    None => Err(SignError::Unavailable),
                };
            }
            self.sign_turn(frame, candidate, test_off)
                .await
                .map_err(sign_error)
        })
    }

    fn codex_ultra(
        &self,
        frame: &Frame,
        candidate: &Candidate,
        now: Timestamp,
    ) -> moepie_gateway::codex::host::Ultra {
        self.codex
            .as_ref()
            .map(|host| host.codex_ultra(frame, candidate, now))
            .unwrap_or_default()
    }

    fn codex_reset_week<'a>(
        &'a self,
        frame: &'a Frame,
        candidate: &'a Candidate,
        began: Instant,
    ) -> Work<'a, bool> {
        match &self.codex {
            Some(host) => host.codex_reset_week(frame, candidate, began),
            None => Box::pin(async { false }),
        }
    }

    fn codex_unauthorized<'a>(&'a self, checkout: &'a Checkout, body: &'a [u8]) -> Work<'a, bool> {
        match &self.codex {
            Some(host) => host.codex_unauthorized(checkout, body),
            None => Box::pin(async { false }),
        }
    }

    fn codex_limits(&self, checkout: &Checkout, sent: Instant, limits: Vec<Limit>) {
        if let Some(host) = &self.codex {
            host.codex_limits(checkout, sent, limits);
        }
    }

    fn catalog(&self, key: &str, headers: &axum::http::HeaderMap, query: &str) -> Catalog {
        self.codex
            .as_ref()
            .map_or_else(Catalog::default, |host| host.catalog(key, headers, query))
    }
}

fn sign_error(err: Error) -> SignError {
    match err {
        Error::Refused => SignError::Revoked,
        Error::Conflict | Error::Proxy => SignError::Blocked,
        Error::Timeout => SignError::Timeout,
        _ => SignError::Unavailable,
    }
}

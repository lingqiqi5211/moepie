//! Dispatch each admitted account operation to the host that owns the seat.
use super::*;
use crate::gateway::{current_readings, google};
use moepie_core::allowance::Limit;
use moepie_gateway::{
    codex::host::{Catalog, Checkout, Refresh as SignError},
    live::Accounts,
    plan::Readings,
};
use std::{future::Future, pin::Pin};

type Work<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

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
        Box::pin(async move {
            let mut readings = if let Some(codex) = &self.codex {
                codex.frame_readings(frame, now).await?
            } else {
                frame.subscription_readings(now)?
            };
            google::readings(&self.runtime, frame, &mut readings, &self.google);
            let Some(rows) = readings.accounts.get_mut(ID) else {
                return Some(readings);
            };
            // This is an optional planning observation. Slow seats must not
            // spend the routing deadline or suppress unrelated providers.
            let reading = async {
                for row in rows.iter_mut().filter(|row| !row.disabled) {
                    let key = AccountKey {
                        provider: ID.into(),
                        id: row.id.clone(),
                    };
                    if let Some(usage) =
                        Self::usage(&self.runtime, &frame.generation, key, row.user.clone()).await
                    {
                        if !usage.plan.is_empty() {
                            row.plan = usage.plan;
                        }
                        readings
                            .allowances
                            .insert(format!("{ID}@{}", row.id.to_lowercase()), usage.allowance);
                    }
                }
            };
            let _ = tokio::time::timeout(Duration::from_millis(750), reading).await;
            Some(readings)
        })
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

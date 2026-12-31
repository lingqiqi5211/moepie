//! Automatic local notifications use the same readers, policy, and current
//! account projection as a live report. Nothing here is a manual refresh.
use super::{
    Cached, Card, Request, account_plan, catalog, collect_readings, key_targets, quotas, targets,
};
use crate::Gateway;
use std::{io, sync::Arc};
use tokio::task::spawn_blocking;

impl Gateway {
    pub async fn local_quota_cards(&self) -> io::Result<Vec<Card>> {
        let services = self.services();
        let gateway = self.clone();
        let frame = spawn_blocking(move || gateway.pin()).await?;
        let now = services.clock.now();
        let accounts = frame
            .account_readings(services.accounts.as_deref(), now)
            .await
            .ok_or_else(|| io::Error::other("quota accounts unavailable"))?;
        let mode = Request::automatic(&frame);
        let picks = catalog::with_readings(&frame, now, &accounts, |inventory| {
            let scope = quotas::Scope::local(inventory);
            let source = Cached {
                frame: &frame,
                accounts: &accounts,
                store: &services.quotas,
                now,
                ledger: None,
                peers: &[],
                unrestricted: true,
                pending: Default::default(),
            };
            let all = (String::new(), String::new());
            let mut seats = targets(&source, &scope, std::slice::from_ref(&all));
            let mut plans = Vec::new();
            if matches!(mode, Request::Live) {
                let gap = quotas::Cooldown::default();
                seats.extend(key_targets(&source, &scope, &all, mode, &gap));
                plans = account_plan::targets(&source, &scope, &all, mode, &gap);
            }
            (seats, plans)
        });
        let (samples, plans) = collect_readings(
            services.quota_reader.as_deref(),
            &frame,
            &services.quotas,
            picks,
            (mode, now),
        )
        .await;
        let peers = services.peer_quotas.alert_cards(&frame, now).await;
        let current = self.clone();
        let active = spawn_blocking(move || current.pin()).await?;
        if !Arc::ptr_eq(&active.generation, &frame.generation) {
            return Err(io::Error::other("quota configuration changed"));
        }
        let now = services.clock.now();
        for sample in samples {
            sample.commit(services, &frame, now);
        }
        for plan in plans {
            plan.commit(services, &frame, now);
        }
        let store = services.quotas.clone();
        Ok(spawn_blocking(move || {
            let mut rows = Cached {
                frame: &frame,
                accounts: &accounts,
                store: &store,
                now,
                ledger: None,
                peers: &[],
                unrestricted: true,
                pending: Default::default(),
            }
            .alert_cards();
            rows.extend(peers);
            rows.sort_by_key(|card| match card.kind.as_str() {
                "plan" => 1,
                "balance" => 2,
                _ => 0,
            });
            rows
        })
        .await?)
    }
}

//! Apply the current managed Codex policy to a request's pinned readings.
use super::*;
use moepie_core::accounts::Discovery;
use moepie_gateway::{
    live::{Frame, ReadingScope, Subscriptions},
    own::quotas::Request,
};

impl Host {
    pub(in crate::gateway::codex) async fn read_frame(
        &self,
        frame: &Frame,
        now: Timestamp,
        scope: ReadingScope<'_>,
    ) -> Option<Readings> {
        let Some(subscriptions) = &frame.subscriptions else {
            return frame.subscription_readings(now);
        };
        let (readings, snapshot) = subscriptions.pinned(&frame.generation, now);
        if !scope.wants(ID) {
            return Some(readings);
        }
        Some(self.supplement(frame, readings, snapshot, scope).await)
    }

    pub(in crate::gateway) async fn supplement(
        &self,
        frame: &Frame,
        mut readings: Readings,
        snapshot: Option<Arc<Snapshot>>,
        scope: ReadingScope<'_>,
    ) -> Readings {
        let Some(snapshot) = snapshot else {
            return readings;
        };
        let Some(provider) = frame
            .generation
            .providers
            .get(ID)
            .filter(|p| p.account_only)
        else {
            return readings;
        };
        let initial = self.runtime.pin();
        let Ok(mut settings) = self.maintenance_settings().await else {
            return without_codex(readings);
        };
        if snapshot.discovery == Discovery::Disabled {
            return readings;
        }
        // Stale rows can still be listed, but cannot authorize a managed turn.
        // Returning them without the credit policy would allow a native relay.
        if !matches!(
            snapshot.discovery,
            Discovery::Enabled | Discovery::Recovered
        ) || snapshot.unavailable.contains(ID)
            || !Arc::ptr_eq(
                &frame.generation.local_inputs,
                &initial.generation.local_inputs,
            )
        {
            return without_codex(readings);
        }
        let policy = Arc::new(RoutePolicy::new(&frame.generation, provider));
        let mut reads = Vec::new();
        if matches!(Request::automatic(frame), Request::Live)
            && let Some(rows) = snapshot.accounts.get(ID)
        {
            for row in rows.iter().filter(|row| {
                row.login.enabled()
                    && scope.allows_account(ID, &row.login.key.id)
                    && (row.caps.percent != 0
                        || !row.caps.windows.is_empty()
                        || settings.credits(&row.login.user) != Credits::On
                        || settings.resets(&row.login.user, ResetReason::Week))
            }) {
                let Some(seat) = snapshot.codex_credentials.get(&row.login.key) else {
                    continue;
                };
                let Some(flight) = self.quotas.claim(
                    &row.login.key,
                    &Arc::downgrade(&snapshot),
                    seat,
                    Request::Live,
                ) else {
                    continue;
                };
                let host = self.clone();
                let ask = Authorized {
                    generation: frame.generation.clone(),
                    policy: policy.clone(),
                    key: row.login.key.clone(),
                    user: row.login.user.clone(),
                    seat: seat.observed.seat.clone(),
                    access_only: seat.access_only,
                    model: None,
                    test_off: false,
                };
                reads.push(flight.done.subscribe());
                tokio::spawn(async move {
                    let _ = host.read_usage(&ask, &flight).await;
                });
            }
        }
        // A slow GET never stalls unrelated lanes or replaces known readings
        // with an outage. The frame's caller still has its own overall budget.
        if !reads.is_empty() {
            let _ = tokio::time::timeout(ROUTING_WAIT, finish(reads)).await;
            let Ok(current) = self.maintenance_settings().await else {
                return without_codex(readings);
            };
            settings = current;
        }
        let active = self.runtime.pin();
        let now = self.runtime.clock.now();
        let current = active
            .accounts
            .as_ref()
            .and_then(|db| db.snapshot(&active.generation.local_inputs, now).ok());
        let Some(current) = current.filter(|current| {
            initial.same_inputs(&active)
                && snapshot.discovery == current.discovery
                && matches!(current.discovery, Discovery::Enabled | Discovery::Recovered)
                && !current.unavailable.contains(ID)
        }) else {
            return without_codex(readings);
        };
        if !Arc::ptr_eq(&snapshot, &current) {
            update_pool(&mut readings, &snapshot, &current, &active.generation);
        }
        self.quotas
            .project(&mut readings, &current, &policy, (now, &settings));
        readings
    }
}

fn update_pool(
    readings: &mut Readings,
    pinned: &Snapshot,
    current: &Snapshot,
    generation: &super::super::Generation,
) {
    let active = Subscriptions::project(current, generation);
    let seats: HashMap<_, _> = active
        .accounts
        .get(ID)
        .into_iter()
        .flatten()
        .map(|row| (&row.id, row))
        .collect();
    // Keep pinned membership, order and route facts. The matching workspace
    // can only become less available while this request is waiting.
    if let Some(rows) = readings.accounts.get_mut(ID) {
        rows.retain_mut(|row| {
            let Some(fresh) = seats.get(&row.id) else {
                return false;
            };
            let key = AccountKey {
                provider: ID.into(),
                id: row.id.clone(),
            };
            row.disabled |= fresh.disabled;
            row.test_off &= fresh.test_off;
            row.expires_ms = row.expires_ms.into_iter().chain(fresh.expires_ms).min();
            row.user == fresh.user
                && row.models == fresh.models
                && pinned
                    .codex_credentials
                    .get(&key)
                    .zip(current.codex_credentials.get(&key))
                    .is_some_and(|(old, new)| {
                        old.observed.seat == new.observed.seat && old.access_only == new.access_only
                    })
        });
    }
}

fn without_codex(mut readings: Readings) -> Readings {
    readings.accounts.insert(ID.into(), Vec::new());
    Arc::make_mut(&mut readings.unavailable_accounts).insert(ID.into());
    readings
}

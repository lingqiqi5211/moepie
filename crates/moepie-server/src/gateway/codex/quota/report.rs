use super::*;
use moepie_core::{
    accounts::Discovery,
    quotas::{Card, Failure},
};
use moepie_gateway::{
    live::Frame,
    own::quotas::{Reading, Request},
};

impl Host {
    pub(in crate::gateway) async fn quota_card(
        &self,
        frame: &Frame,
        key: &AccountKey,
        user: &str,
        mode: Request,
    ) -> Result<Option<Reading>, Failure> {
        let now = self.runtime.clock.now();
        let Some(subject) = subject(frame, key, user, now) else {
            return Ok(None);
        };
        let (snapshot, policy) = &subject;
        let Some(seat) = snapshot.codex_credentials.get(key) else {
            return if matches!(mode, Request::Cached) {
                Ok(None)
            } else {
                Err(Failure::Unauthorized)
            };
        };
        let weak = Arc::downgrade(snapshot);
        let sent = if !matches!(mode, Request::Cached)
            && let Some(flight) = self.quotas.claim(key, &weak, seat, mode)
        {
            let ask = Authorized {
                generation: frame.generation.clone(),
                policy: policy.clone(),
                key: key.clone(),
                user: user.into(),
                seat: seat.observed.seat.clone(),
                access_only: seat.access_only,
                model: None,
                test_off: false,
            };
            // The existing flight owns only a reservation, never a cache lock.
            // Hold it through the await so cancellation releases the seat.
            Some(
                self.read_usage(&ask, &flight)
                    .await
                    .map_err(crate::gateway::quotas::login_failure)?,
            )
        } else {
            None
        };
        Ok(self.kept_card(key, user, &subject, sent))
    }

    fn kept_card(
        &self,
        key: &AccountKey,
        user: &str,
        subject: &(Arc<Snapshot>, Arc<RoutePolicy>),
        sent: Option<Instant>,
    ) -> Option<Reading> {
        let (snapshot, policy) = subject;
        let seat = snapshot.codex_credentials.get(key)?;
        let weak = Arc::downgrade(snapshot);
        let (sampled, fresh, plan, mut limits) = {
            let cache = self.quotas.lock();
            let entry = cache.entries.get(key)?;
            let credential = entry.credential.as_ref()?;
            if !entry.snapshot.ptr_eq(&weak)
                || credential.observed != seat.observed
                || credential.access_only != seat.access_only
                || credential.user != user
                || &credential.policy != policy
            {
                return None;
            }
            let sampled = entry.windows.values().map(|(at, _)| *at).max()?;
            let fresh = entry.windows.values().any(|(at, _)| sent == Some(*at));
            let plan = entry.plan.as_ref().map(|(_, plan)| plan.clone());
            let limits: Vec<_> = entry
                .windows
                .values()
                .map(|(_, limit)| limit.clone())
                .collect();
            (sampled, fresh, plan, limits)
        };
        limits.sort_by(|a, b| (a.span, &a.model, &a.name).cmp(&(b.span, &b.model, &b.name)));
        let read_at = self.runtime.clock.now().checked_sub(sampled.elapsed()).ok();
        Some(Reading::new(
            Card {
                windows: limits
                    .into_iter()
                    .map(|limit| {
                        crate::gateway::quotas::allowance_window(moepie_core::allowance::Window {
                            limit,
                            ..Default::default()
                        })
                    })
                    .collect(),
                read_at,
                plan: plan.unwrap_or_default(),
                ..Card::default()
            },
            fresh,
        ))
    }
}

fn subject(
    frame: &Frame,
    key: &AccountKey,
    user: &str,
    now: Timestamp,
) -> Option<(Arc<Snapshot>, Arc<RoutePolicy>)> {
    let (_, snapshot) = frame.subscriptions.as_ref()?.pinned(&frame.generation, now);
    let snapshot = snapshot?;
    if !matches!(
        snapshot.discovery,
        Discovery::Enabled | Discovery::Recovered
    ) || snapshot.unavailable.contains(ID)
    {
        return None;
    }
    snapshot
        .accounts
        .get(ID)?
        .iter()
        .find(|row| row.login.key == *key && row.login.enabled() && row.login.user == user)?;
    let provider = frame
        .generation
        .providers
        .get(ID)
        .filter(|p| p.account_only)?;
    let policy = Arc::new(RoutePolicy::new(&frame.generation, provider));
    Some((snapshot, policy))
}

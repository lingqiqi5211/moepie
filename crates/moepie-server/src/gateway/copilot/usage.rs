use super::*;
use moepie_core::{
    allowance::{Allowance, Window},
    quotas::Failure,
};
use std::sync::atomic::Ordering;

pub struct Reading {
    pub observed_at: Timestamp,
    pub plan: String,
    pub access_sku: String,
    pub windows: Vec<Window>,
    pub allowance: Allowance,
    pub(in crate::gateway) sampled: bool,
}

struct Flight(Arc<AtomicBool>);
impl Flight {
    fn claim(pending: &Arc<AtomicBool>) -> Option<Self> {
        pending
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(pending.clone()))
    }
}
impl Drop for Flight {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Host {
    pub(in crate::gateway) async fn usage(
        runtime: &Arc<Runtime>,
        generation: &Arc<Generation>,
        key: AccountKey,
        user: String,
        mode: QuotaRequest,
    ) -> Result<Option<Reading>, Failure> {
        let check = Check {
            generation: generation.clone(),
            key,
            user,
            model: None,
            test_off: false,
        };
        let ready = checked(runtime, &check)
            .await
            .map_err(crate::gateway::quotas::login_failure)?;
        if matches!(mode, QuotaRequest::AfterQuota)
            && !Arc::ptr_eq(&runtime.pin().generation, generation)
        {
            return Ok(None);
        }
        let slot = runtime.copilot.seat(&check.key);
        let cached = matches!(mode, QuotaRequest::Cached);
        let (flight, prefer_cli) = {
            let mut state = if cached {
                let Ok(lock) = slot.try_lock() else {
                    return Ok(None);
                };
                lock
            } else {
                slot.lock().await
            };
            state.bind(&ready);
            let fresh = state
                .usage
                .as_ref()
                .is_some_and(|(until, _, _)| *until > Instant::now());
            if cached || fresh && !mode.forced() {
                return Ok(state.reading(runtime.clock.now(), false));
            }
            let flight = Flight::claim(&state.usage_pending).ok_or(Failure::Deferred)?;
            let prefer_cli = state
                .session
                .as_ref()
                .is_some_and(|session| session.uses_cli() && !session.rejected());
            (flight, prefer_cli)
        };
        let sampled = runtime.clock.now();
        let quota = fetch(&ready, runtime.copilot_fixture, prefer_cli).await?;
        if checked(runtime, &check)
            .await
            .map_err(crate::gateway::quotas::login_failure)?
            .identity
            != ready.identity
        {
            return Ok(None);
        }
        let mut state = slot.lock().await;
        if !Arc::ptr_eq(&state.usage_pending, &flight.0) {
            return Ok(None);
        }
        state.usage = Some((Instant::now() + Duration::from_secs(60), sampled, quota));
        Ok(state.reading(runtime.clock.now(), true))
    }
}

async fn fetch(
    ready: &Ready,
    fixture: Option<moepie_gateway::copilot::Loopback>,
    prefer_cli: bool,
) -> Result<Entitlement, Failure> {
    let cli = ready.identity.cli.as_ref();
    let preferred = cli.filter(|_| prefer_cli);
    let observed = async {
        let request = usage_request_for(
            preferred.unwrap_or(&ready.identity.auth),
            fixture,
            preferred.is_some(),
        );
        let (status, bytes) = ready.network.send(request).await?;
        if status == 401
            && preferred.is_none()
            && let Some(cli) = cli
        {
            return ready
                .network
                .send(usage_request_for(cli, fixture, true))
                .await;
        }
        Ok::<_, Error>((status, bytes))
    };
    let (status, bytes) = tokio::time::timeout(Duration::from_secs(2), observed)
        .await
        .map_err(|_| Failure::Temporary)?
        .map_err(crate::gateway::quotas::login_failure)?;
    if status != 200 {
        return Err(Failure::http(status));
    }
    serde_json::from_slice(&bytes).map_err(|_| Failure::Unavailable)
}

impl State {
    fn reading(&self, now: Timestamp, sampled: bool) -> Option<Reading> {
        let (_, observed_at, usage) = self.usage.as_ref()?;
        let windows = usage.windows();
        let mut allowance = Allowance::from_windows(windows.clone(), now);
        let free: Vec<_> = self
            .models
            .iter()
            .flat_map(|(_, models)| &models.models)
            .filter(|m| m.free)
            .map(|m| m.id.clone())
            .collect();
        for limit in &mut allowance.limits {
            if limit.name == "Premium requests" {
                let free = free.clone();
                limit.matches = Some(Arc::new(move |model| {
                    model != "gpt-4.1" && !free.iter().any(|id| id.eq_ignore_ascii_case(model))
                }));
            }
        }
        Some(Reading {
            observed_at: *observed_at,
            plan: copilot::plan_label(&usage.plan, &usage.sku),
            access_sku: usage.sku.clone(),
            windows,
            allowance,
            sampled,
        })
    }
}

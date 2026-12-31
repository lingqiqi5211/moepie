use super::{Frame, Request, Sample, Target};
use crate::{
    Gateway,
    plan::{Candidate, Credential},
};
use moepie_core::{accounts::AccountKey, quotas::user_key};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::task::JoinSet;

#[cfg(test)]
#[path = "../../../../../../tests/unit-rust/src/private/quota_refusal.rs"]
mod tests;

pub(crate) struct Tasks(Mutex<Option<JoinSet<()>>>);

impl Default for Tasks {
    fn default() -> Self {
        Self(Mutex::new(Some(JoinSet::new())))
    }
}

impl Tasks {
    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        if let Some(tasks) = self.0.lock().unwrap().as_mut() {
            while tasks.try_join_next().is_some() {}
            tasks.spawn(task);
        }
    }

    pub(crate) async fn drain(&self) {
        let tasks = self.0.lock().unwrap().take();
        if let Some(mut tasks) = tasks {
            while tasks.join_next().await.is_some() {}
        }
    }
}

pub(crate) fn after_quota(gateway: &Gateway, frame: &Arc<Frame>, candidate: &Candidate) {
    let Credential::Account { id, user, .. } = &candidate.credential else {
        return;
    };
    if !frame.generation.settings.quota_reads_asked || candidate.provider.is_remote() {
        return;
    }
    let services = gateway.services();
    let Some(reader) = services.quota_reader.clone() else {
        return;
    };
    let seat = AccountKey {
        provider: candidate.provider.id.clone(),
        id: id.clone(),
    };
    let now = services.clock.now();
    let serial = frame.generation.serial;
    let Some(pending) = services.quotas.stale_subscription(serial, &seat, now) else {
        return;
    };
    let (gateway, frame, user) = (gateway.clone(), frame.clone(), user.clone());
    services.subscription_reads.spawn(async move {
        let Some(claim) = pending.ready(now).await else {
            return;
        };
        if !Arc::ptr_eq(&gateway.pin().generation, &frame.generation) {
            return;
        }
        let services = gateway.services();
        let attempt = services.quotas.begin_read(serial);
        let reading = tokio::time::timeout(
            Duration::from_secs(27),
            reader.sample(&frame, &seat, &user, Request::AfterQuota),
        )
        .await;
        if let Ok(Ok(Some(reading))) = reading
            && Arc::ptr_eq(&gateway.pin().generation, &frame.generation)
        {
            let target = Target {
                seat,
                user: user_key(&user),
                allow_legacy: false,
                key: None,
            };
            Sample(target, attempt, Ok(reading), Some(claim)).commit(
                services,
                &frame,
                services.clock.now(),
            );
        }
    });
}

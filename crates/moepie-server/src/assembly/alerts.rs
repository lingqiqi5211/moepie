//! Only a trusted local host can start desktop notifications. The gateway does
//! not consume the user's alert marks when no host is listening.
use super::{Control, Runtime};
use moepie_core::quotas::alerts::Monitor;
use std::sync::Arc;

pub(super) fn monitor(runtime: &Runtime) -> Arc<Monitor> {
    Arc::new(Monitor::new(&runtime.root, runtime.clock.clone()))
}
use moepie_core::quotas::alerts::Alert;
use std::{io, time::Duration};
use tokio::{
    sync::watch,
    task::spawn_blocking,
    time::{sleep, timeout},
};

impl Control {
    pub async fn poll_quota_alerts(&self) -> io::Result<Vec<Alert>> {
        let Some(monitor) = self.alerts.clone() else {
            return Ok(vec![]);
        };
        let cfg = monitor.clone();
        let Some(thresholds) = spawn_blocking(move || cfg.thresholds()).await?? else {
            return Ok(vec![]);
        };
        let cards = timeout(Duration::from_secs(60), self.gateway.local_quota_cards())
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "quota readings"))??;
        let now = self.gateway.services().clock.now();
        spawn_blocking(move || monitor.collect(&cards, thresholds, now)).await?
    }

    /// Closing the wake sender ends this watch. No network access when all
    /// thresholds are off. Marks are saved even if the OS declines a notification.
    pub async fn watch_quota_alerts(
        &self,
        mut wake: watch::Receiver<()>,
        mut send: impl FnMut(Alert),
    ) {
        let mut wait = Duration::from_secs(60);
        loop {
            tokio::select! {
                biased;
                signal = wake.changed() => if signal.is_err() { return; },
                _ = sleep(wait) => {},
            }
            match self.poll_quota_alerts().await {
                Ok(alerts) => alerts.into_iter().for_each(&mut send),
                Err(_) => eprintln!("quota alerts: poll failed"),
            }
            wait = Duration::from_secs(300);
        }
    }
}

//! Desktop host policy and durable, cross-process alert marks. No HTTP routes.
use super::{Alert, Card, Marks, Thresholds, Timestamp};
use crate::{
    clock::Clock,
    fs_store::{self, StateFile},
};
use serde::Deserialize;
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    usage_alert: i32,
    balance_alert: f64,
    reset_reminder: i32,
}

pub struct Monitor {
    settings: PathBuf,
    marks: StateFile<Marks>,
}

impl Monitor {
    pub fn new(root: &Path, clock: Arc<dyn Clock>) -> Self {
        Self {
            settings: root.join("settings.json"),
            marks: StateFile::new(root.join("usage-alerts.json"), clock),
        }
    }

    pub fn thresholds(&self) -> io::Result<Option<Thresholds>> {
        let Some(bytes) = fs_store::read(&self.settings)? else {
            return Ok(None);
        };
        let cfg: Settings =
            serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                .map_err(|_| io::Error::other("unreadable quota alert settings"))?;
        if !(0..=100).contains(&cfg.usage_alert)
            || !(0..=168).contains(&cfg.reset_reminder)
            || cfg.balance_alert < 0.0
            || !cfg.balance_alert.is_finite()
        {
            return Err(io::Error::other("invalid quota alert settings"));
        }
        let thresholds = Thresholds {
            usage_percent: cfg.usage_alert,
            balance: cfg.balance_alert,
            reminder: Duration::from_secs(cfg.reset_reminder as u64 * 3600),
        };
        Ok((thresholds != Thresholds::default()).then_some(thresholds))
    }

    pub fn collect(
        &self,
        cards: &[Card],
        thresholds: Thresholds,
        now: Timestamp,
    ) -> io::Result<Vec<Alert>> {
        // Recheck the opt-in after sampling as a user may have turned alerts off.
        if self.thresholds()? != Some(thresholds) {
            return Ok(vec![]);
        }
        let before = self
            .marks
            .read()
            .map_err(io::Error::other)?
            .map(|s| s.value)
            .unwrap_or_default();
        let mut after = (*before).clone();
        let alerts = after.evaluate(cards, thresholds, now);
        if after == *before {
            return Ok(alerts);
        }
        // Re-evaluate under the file lock before handing notifications to the host.
        self.marks
            .update(|marks| marks.evaluate(cards, thresholds, now))
            .map_err(io::Error::other)
    }
}

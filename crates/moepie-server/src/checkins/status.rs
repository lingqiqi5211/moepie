//! Trusted local read. Keep presentation separate from scheduling and HTTP reports.
use super::{AccountKey, Error, Inventory, Job, Local, MANUAL_BUDGET, Mode, Result, legacy_action};
use moepie_core::quotas::{
    Card, Checkin, LocatedCard,
    checkins::{FailureReason, Reading, Shown},
};
use tokio::{task::spawn_blocking, time::Instant};

pub struct Status {
    key: AccountKey,
    by: String,
    on: bool,
    pub automatic: bool,
    pub off: bool,
    pub supported: bool,
    pub shown: Shown,
}

impl Local {
    pub(crate) async fn status(&self, key: AccountKey) -> Result<Status> {
        let runtime = self.runtime.upgrade().ok_or(Error::Stopped)?;
        let job = Job {
            stop: self.stop.clone(),
            end: Instant::now() + MANUAL_BUDGET,
            mode: Mode::Manual,
        };
        // A status lookup must not wait behind a blocked plugin hook or
        // acquire a reservation. Reading a broken journal can return stale data.
        spawn_blocking(move || {
            let inventory = Inventory::read(&runtime, &job)?;
            let row = inventory.candidate(&key)?;
            let supported = legacy_action(row).is_ok();
            let automatic = supported
                && inventory
                    .eligible(Mode::Automatic)
                    .iter()
                    .any(|r| r.target().key == key);
            let shown = runtime.checkins.shown(row);
            job.check()?;
            Ok(Status {
                key,
                automatic,
                supported,
                by: row.by(),
                on: row.target().on,
                off: row.off(&inventory.settings.policy),
                shown,
            })
        })
        .await
        .map_err(|_| Error::Unavailable)?
    }
}

impl Status {
    /// Annotate a copy only when the caller still has this exact local seat.
    pub fn project(&self, row: &LocatedCard) -> Option<Card> {
        if !self.on
            || row.card.provider != self.key.provider
            || row.account_id != self.key.id
            || !row.card.from.is_empty()
            || row.card.gateway_key
            || !matches!(row.card.kind.as_str(), "" | "subscription")
        {
            return None;
        }
        let mut card = row.card.clone();
        card.checkins = self.supported;
        card.checkin_by.clone_from(&self.by);
        card.checkin_off = self.off;
        card.checkin = self.shown.reading.as_ref().map(summary);
        Some(card)
    }
}

fn summary(row: &Reading) -> Checkin {
    let record = &row.record;
    let answer = &record.answer;
    Checkin {
        user: row.user.clone(),
        day: record.day.clone(),
        at: Some(record.at),
        outcome: serde_json::json!(answer.outcome)
            .as_str()
            .expect("check-in outcome string")
            .into(),
        credit: answer.credit,
        streak: answer.streak,
        until: answer.until,
        offline: answer.failure == Some(FailureReason::Unanswered),
        tries: i64::from(record.tries),
        by: row.by.clone(),
        msg: String::new(),
    }
}

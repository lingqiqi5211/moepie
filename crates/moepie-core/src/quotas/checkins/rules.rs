use super::{Cadence, Candidate, Mode};
use crate::{
    clock::{TimeZone, Timestamp},
    plugins::rpc::{CheckinOutcome, Reward},
    quotas::{optional_time, time},
};
use jiff::tz::Offset;
use serde::{Deserialize, Serialize};
use std::{sync::LazyLock, time::Duration};

const RECHECK: Duration = Duration::from_secs(30 * 60);
static BEIJING: LazyLock<TimeZone> =
    LazyLock::new(|| TimeZone::fixed(Offset::from_seconds(8 * 3600).expect("UTC+8")));

pub(super) fn day(at: Timestamp) -> String {
    BEIJING.to_datetime(at).date().to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OwnApp {
    #[serde(rename = "own-app")]
    Required,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Outcome {
    Standard(CheckinOutcome),
    App(OwnApp),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailureReason {
    /// The execution layer established that the provider gave no response.
    Unanswered,
    SignInRequired,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub outcome: Outcome,
    pub credit: f64,
    pub streak: i64,
    #[serde(
        default,
        with = "optional_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub until: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<FailureReason>,
}

impl From<Reward> for Answer {
    fn from(reward: Reward) -> Self {
        Self {
            outcome: Outcome::Standard(reward.outcome),
            credit: nonnegative(reward.credit),
            streak: nonnegative(reward.streak).round() as i64,
            until: reward.until.parse().ok(),
            failure: None,
        }
    }
}

fn nonnegative(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

impl Answer {
    pub(super) fn valid(&self) -> bool {
        self.credit.is_finite()
            && self.credit >= 0.0
            && self.streak >= 0
            && (self.failure.is_none() || self.failed())
    }

    fn failed(&self) -> bool {
        self.outcome == Outcome::Standard(CheckinOutcome::Failed)
    }

    fn offline(&self) -> bool {
        self.failure == Some(FailureReason::Unanswered)
    }

    fn claimed(&self) -> bool {
        self.outcome == Outcome::Standard(CheckinOutcome::Claimed)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub day: String,
    #[serde(with = "time")]
    pub at: Timestamp,
    pub answer: Answer,
    /// Previous consecutive unanswered attempts on this Beijing day.
    pub tries: u32,
    #[serde(
        default,
        with = "optional_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub claimed: Option<Timestamp>,
}

#[derive(Debug)]
pub struct Reading {
    pub user: String,
    pub by: String,
    pub record: Record,
    pub asked: bool,
    pub again: bool,
    pub next_automatic: Option<Timestamp>,
}

impl Record {
    pub(super) fn from_attempt(at: Timestamp, answer: Answer, previous: Option<&Self>) -> Self {
        let today = day(at);
        let tries = previous
            .filter(|old| old.day == today && old.answer.offline() && answer.offline())
            .map_or(0, |old| old.tries.saturating_add(1));
        let claimed = if answer.claimed() {
            Some(at)
        } else {
            previous.and_then(|old| old.claimed_on(&today))
        };
        Self {
            day: today,
            at,
            answer,
            tries,
            claimed,
        }
    }

    pub(super) fn valid(&self) -> bool {
        self.day == day(self.at)
            && self.answer.valid()
            && (self.tries == 0 || self.answer.offline())
            && self.claimed.is_none_or(|at| day(at) == self.day)
    }

    fn claimed_on(&self, today: &str) -> Option<Timestamp> {
        self.claimed
            .filter(|&at| day(at) == today)
            .or_else(|| (self.day == today && self.answer.claimed()).then_some(self.at))
    }

    fn unclaimed_answer(&self) -> bool {
        matches!(
            self.answer.outcome,
            Outcome::Standard(
                CheckinOutcome::Done | CheckinOutcome::Inactive | CheckinOutcome::Ineligible
            )
        ) && self.claimed_on(&self.day).is_none()
    }

    fn provisional(&self) -> bool {
        self.unclaimed_answer() && BEIJING.to_datetime(self.at).hour() < 12
    }

    fn retry_after(&self) -> Duration {
        if self.answer.offline() {
            RECHECK.min(Duration::from_secs(60 << self.tries.min(5)))
        } else {
            RECHECK
        }
    }

    fn next_automatic(&self, cadence: Cadence) -> Option<Timestamp> {
        let date = BEIJING.to_datetime(self.at).date();
        let midnight = date
            .tomorrow()
            .ok()
            .and_then(|next| BEIJING.to_timestamp(next.at(0, 0, 0, 0)).ok());
        let retry = if self.answer.failed() {
            self.at.checked_add(self.retry_after()).ok()
        } else if cadence == Cadence::Campaign || self.provisional() && self.answer.until.is_none()
        {
            self.at.checked_add(RECHECK).ok()
        } else {
            None
        };
        [midnight, self.answer.until, retry]
            .into_iter()
            .flatten()
            .min()
    }

    pub(super) fn settled(&self, now: Timestamp, mode: Mode, cadence: Cadence) -> bool {
        if self.day != day(now) || self.answer.until.is_some_and(|until| until <= now) {
            return false;
        }
        match mode {
            Mode::Automatic => self.next_automatic(cadence).is_none_or(|next| now < next),
            Mode::Manual => {
                cadence == Cadence::Daily && !self.answer.failed() && !self.unclaimed_answer()
            }
        }
    }

    pub(super) fn reading(&self, candidate: &Candidate, asked: bool) -> Reading {
        Reading {
            user: candidate.target.user.clone(),
            by: candidate.by(),
            record: self.clone(),
            asked,
            again: self.provisional(),
            next_automatic: self.next_automatic(candidate.cadence()),
        }
    }
}

#[cfg(test)]
#[path = "../../../../../tests/unit-rust/src/private/checkin_rules.rs"]
mod tests;

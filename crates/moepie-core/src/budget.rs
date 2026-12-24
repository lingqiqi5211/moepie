//! Budget calculations for gateway keys and providers. All operations that
//! consult the ledger are blocking. Use one long-lived Limiter per process.
mod estimate;
mod limit;
mod spend;
mod store;

use crate::usage::Error;
use jiff::Timestamp;

pub use estimate::{Estimate, Target};
pub use limit::{Limit, Limits, MAX_DAYS, MAX_HOURS, MAX_LIMITS, Period, Window};
pub(crate) use store::SCHEMA;
pub use store::{Limiter, Reservation};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Key,
    Provider,
}

/// Use stable IDs. Pass an issued key and its issuer as two accounts, in
/// that order. The provider budget covers all its models and keys.
#[derive(Clone, Copy, Debug)]
pub struct Account<'a> {
    pub scope: Scope,
    pub id: &'a str,
    pub limits: &'a Limits,
}

#[derive(Debug, Clone, Copy)]
pub struct Status {
    pub limit: Limit,
    pub window: Window,
    pub calls: i64,
    pub tokens: i64,
    pub cost: f64,
    pub unpriced: i64,
    pub in_flight: i64,
    pub reserved: i64,
    pub reserved_cost: f64,
}

impl Status {
    pub fn tokens_left(&self) -> i64 {
        (self.limit.tokens - self.tokens).max(0)
    }
    pub fn cost_left(&self) -> f64 {
        (self.limit.cost - self.cost).max(0.)
    }
    pub fn spent(&self) -> bool {
        self.limit.tokens > 0 && self.tokens >= self.limit.tokens
            || self.limit.cost > 0. && self.cost >= self.limit.cost
    }
    pub fn held(&self) -> bool {
        self.limit.tokens > 0 && self.tokens.saturating_add(self.reserved) >= self.limit.tokens
            || self.limit.cost > 0. && self.cost + self.reserved_cost >= self.limit.cost
    }
    pub fn retry_after(&self, now: Timestamp) -> i64 {
        ((self.window.reset.duration_since(now).as_secs_f64() + 0.999) as i64).max(1)
    }
    fn share(&self) -> f64 {
        let mut share = 0f64;
        if self.limit.tokens > 0 {
            share = self.tokens as f64 / self.limit.tokens as f64;
        }
        if self.limit.cost > 0. {
            share = share.max(self.cost / self.limit.cost);
        }
        share
    }
    /// Display the spent cap that resets last, otherwise the fullest cap.
    pub fn binding(all: &[Self]) -> Option<&Self> {
        all.iter().reduce(|best, s| {
            let replace = match (best.spent(), s.spent()) {
                (true, true) => s.window.reset > best.window.reset,
                (false, false) => s.share() > best.share(),
                (_, spent) => spent,
            };
            if replace { s } else { best }
        })
    }
}

/// Both variants refuse admission. Only an exhausted budget has a reset
/// time. Leave HTTP status and presentation to the gateway.
#[derive(Debug, thiserror::Error)]
pub enum Denied {
    #[error("{scope:?} budget reached for {id}")]
    Exhausted {
        scope: Scope,
        id: String,
        status: Box<Status>,
    },
    #[error("budget unavailable: {0}")]
    Unavailable(#[from] Error),
}

impl From<rusqlite::Error> for Denied {
    fn from(error: rusqlite::Error) -> Self {
        Self::Unavailable(error.into())
    }
}

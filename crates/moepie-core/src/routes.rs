//! Routing configuration and request planning.
pub mod admission;
pub mod groups;
mod order;
mod plan;
mod rules;
mod samples;

// Amortize a history sweep over a batch of new routing identities.
const HISTORY_BATCH: usize = 4096;

pub use jiff::{Timestamp, tz::TimeZone};
pub use order::{Mode, Order, Scheduler, Seat, Strategy};
pub use plan::{Candidate, GroupSelection, Plan, PlanRow, Planning, Pool, Skip, Skipped};
pub use rules::{RuleHit, Turn, decide_rule};
pub use samples::{Samples, Speed, Timing};

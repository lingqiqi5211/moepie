//! Accounting for completed calls. Capture elapsed times before handing a call
//! to the ledger. Only `try_append` belongs on the response path.

mod aggregate;
mod aliases;
mod billing;
mod cache;
mod clean;
mod cleared;
mod csv;
pub(crate) mod database;
mod export;
mod ingest;
mod model;
mod period;
mod query;
mod record;
mod reported;
mod summary;
mod timing;
mod window_calls;
mod writer;

use std::{io, path::Path};

pub use aliases::Aliases;
pub use billing::{UsageNames, UsageView};
pub use csv::CSV_HEADER;
pub use ingest::{
    IngestFault, MAX_REPORT_BYTES, MAX_REPORT_RECORDS, ReportedBatch, parse_reported,
};
use jiff::{Timestamp, tz::TimeZone};
pub use period::viewer_zone;
pub use record::{Attempt, CompletedCall, Decode, Record, UpParts};
pub use reported::{IngestRecord, IngestResult, IngestStatus};
pub use summary::Summary;
pub use writer::{CloseError, SqliteLedger};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("usage storage: {0}")]
    Storage(#[from] io::Error),
    #[error("usage database: {0}")]
    Database(String),
    #[error("usage database temporarily unavailable: {0}")]
    Retry(String),
    #[error("invalid usage data: {0}")]
    Invalid(&'static str),
    #[error("usage export: {0}")]
    Export(String),
    #[error("usage queue full")]
    Full,
    #[error("usage writer stopped")]
    Stopped,
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode::*;
        match error.sqlite_error_code() {
            Some(
                DatabaseBusy
                | DatabaseLocked
                | DiskFull
                | SystemIoFailure
                | CannotOpen
                | ReadOnly
                | FileLockingProtocolFailed,
            ) => Self::Retry(error.to_string()),
            _ => Self::Database(error.to_string()),
        }
    }
}

/// Each method except `try_append` can block. Use a blocking worker in async code.
pub trait Ledger: Send + Sync {
    fn open(directory: &Path) -> Result<Self, Error>
    where
        Self: Sized;

    /// Queue one completed call without waiting for storage. Acceptance alone
    /// does not guarantee durability. A full queue or failed writer is visible.
    fn try_append(&self, call: CompletedCall) -> Result<(), Error>;

    /// Wait for prior writes and the compatibility export. An export failure
    /// leaves committed rows in SQLite. Never resubmit them.
    fn flush(&self) -> Result<(), Error>;

    fn request(&self, id: i64) -> Result<Option<Row>, Error>;
    fn requests(&self, filter: &Filter, page: &Page) -> Result<Rows, Error>;
    fn totals(&self, filter: &Filter) -> Result<Totals, Error>;
    fn groups(&self, filter: &Filter, by: Dimension, page: &Page) -> Result<Report, Error>;
    /// Both bounds are required. Include empty periods between them.
    fn series(&self, filter: &Filter, unit: Unit, zone: &TimeZone) -> Result<Vec<Point>, Error>;
}

/// Exact matches combined with AND. `from` is inclusive and `to` exclusive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub from: Option<Timestamp>,
    pub to: Option<Timestamp>,
    pub provider: Option<String>,
    pub account_id: Option<String>,
    pub provider_account: Option<String>,
    pub model: Option<String>,
    pub served: Option<String>,
    pub app: Option<String>,
    pub agent: Option<String>,
    pub caller_key_id: Option<String>,
    pub provider_key_id: Option<String>,
    pub session: Option<String>,
    pub route_id: Option<i64>,
    pub source: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Page {
    pub limit: u16,
    pub cursor: Option<String>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            limit: 50,
            cursor: None,
        }
    }
}

#[derive(Debug)]
pub struct Rows {
    pub items: Vec<Row>,
    pub next_cursor: Option<String>,
}

#[derive(Debug)]
pub struct Row {
    pub id: i64,
    pub record: Record,
    pub decode: Option<Decode>,
    /// At this query's prices. The original `record.cost` is unchanged.
    pub charge: crate::pricing::Charge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dimension {
    Provider,
    AccountId,
    ProviderAccount,
    Model,
    ModelAtProvider,
    /// Legacy Models summary, split by destination and by a router's pick.
    ModelSummary,
    Served,
    App,
    Agent,
    CallerKey,
    ProviderKey,
    Session,
    Upstream,
    Source,
}

#[derive(Clone, Debug)]
pub struct Report {
    /// Entire selection, including groups outside this page.
    pub totals: Totals,
    pub groups: Vec<Group>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// Missing attribution is one separate bucket.
    pub value: Option<String>,
    /// Session IDs are local to an agent. Unattributed sessions share one bucket.
    pub session_agent: Option<String>,
    /// Distinguishes matching account labels, key IDs or model names at
    /// different providers. `Model` and management `AccountId` stay global.
    pub provider: Option<String>,
    /// For ModelSummary only. `value` is the pick when the router named one.
    pub router: Option<String>,
    /// Historical host or the account it named, independent of current settings.
    pub place: Option<String>,
    pub totals: Totals,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Hour,
    Day,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Point {
    pub start: Timestamp,
    pub totals: Totals,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Totals {
    pub requests: i64,
    pub errors: i64,
    pub retried: i64,
    pub loops: i64,
    pub input: i64,
    pub output: i64,
    pub reasoning: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub cache_write_1h: i64,
    pub cache_unknown: i64,
    pub cache_unknown_calls: i64,
    pub timed: i64,
    pub ttft_ms: i64,
    pub decode_n: i64,
    pub decode_ms: i64,
    pub decode_out: i64,
    pub credits: Option<f64>,
    pub credited: i64,
    /// Only known costs contribute. An explicit zero is a known cost.
    pub cost_usd: Option<f64>,
    pub cache_saved_usd: f64,
    pub unpriced: i64,
    pub up_bytes: i64,
    pub down_bytes: i64,
    pub image_files_saved: i64,
    pub up_calls: i64,
    pub up_measured: i64,
    pub up_system: i64,
    pub up_tools: i64,
    pub up_images: i64,
}

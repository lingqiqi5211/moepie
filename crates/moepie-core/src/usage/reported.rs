use std::collections::HashSet;

use rusqlite::TransactionBehavior;
use serde::Serialize;

use super::{Error, ReportedBatch, SqliteLedger, database};

// A partial index keeps gateway RIDs independent and includes previously
// imported reported calls. Old duplicate rows, if any, remain intact.
pub(super) const SCHEMA: &str =
    "CREATE INDEX reported_ids ON details(line->>'rid') WHERE line->>'source'='reported'";

#[derive(Debug, Serialize)]
pub struct IngestResult {
    pub accepted: usize,
    pub skipped: usize,
    pub records: Vec<IngestRecord>,
}

#[derive(Debug, Serialize)]
pub struct IngestRecord {
    pub index: usize,
    pub rid: String,
    pub status: IngestStatus,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum IngestStatus {
    Accepted,
    Skipped,
}

impl SqliteLedger {
    /// Validate the entire body with `parse_reported` first. A successful
    /// result means SQLite committed, even when the compatibility export
    /// has to catch up later. Run on a blocking worker.
    pub fn ingest_reported(&self, batch: ReportedBatch) -> Result<IngestResult, Error> {
        let mut db = database::connect(&self.path, true)?;
        let write = self.write_guard();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut known=tx.prepare("SELECT EXISTS(SELECT 1 FROM details INDEXED BY reported_ids WHERE line->>'source'='reported' AND line->>'rid'=?1)")?;
        let mut records = Vec::with_capacity(batch.0.len());
        let mut seen = HashSet::new();
        let mut accepted = Vec::new();
        for (index, call) in batch.0.iter().enumerate() {
            let rid = &call.record().request_id;
            let status =
                if seen.insert(rid) && !known.query_row([rid], |row| row.get::<_, bool>(0))? {
                    accepted.push(call);
                    IngestStatus::Accepted
                } else {
                    IngestStatus::Skipped
                };
            records.push(IngestRecord {
                index,
                rid: rid.clone(),
                status,
            });
        }
        drop(known);
        let count = accepted.len();
        if count != 0 {
            database::append(&tx, accepted)?;
        }
        tx.commit()?;
        drop(write);
        if count != 0 {
            self.wake_export(&db);
        }
        Ok(IngestResult {
            accepted: count,
            skipped: records.len() - count,
            records,
        })
    }
}

use std::{path::Path, time::Duration};

use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};

use super::{CompletedCall, Error, Record, export};
use crate::fs_store::{FileLock, prepare_private};

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/usage.rs"]
mod tests;

pub(super) const FILE: &str = "usage.sqlite3";
pub(super) const WAIT: Duration = Duration::from_secs(10);
const APP_ID: i32 = 0x4d4f4555; // MOEU
const VERSION: i32 = 8;

// Persisted bits. Do not repurpose a bit on a schema upgrade. Raw boolean
// fields, including absent vs false, also survive in the original JSON line.
pub(crate) mod flags {
    pub const HANDED_ON: i64 = 1;
    pub const FAILED: i64 = 1 << 1;
    pub const RETRIED: i64 = 1 << 2;
    pub const LOOP: i64 = 1 << 3;
    pub const CACHE_UNKNOWN: i64 = 1 << 4;
    pub const UNCOUNTED: i64 = 1 << 5;
    pub const MEASURED: i64 = 1 << 6;
    pub const QUIET: i64 = 1 << 7;
    pub const REMOTE: i64 = 1 << 8;
}

impl Record {
    pub fn failed(&self) -> bool {
        self.status >= 400 || !self.error.is_empty()
    }

    pub fn is_rejected(&self) -> bool {
        self.rejected || (self.provider.is_empty() && self.status >= 400)
    }

    pub fn cache_not_counted(&self) -> bool {
        self.cache_unknown
            || (matches!(self.provider.as_str(), "kiro" | "kiro-plugin")
                && self.cache_read == 0
                && self.cache_write == 0)
    }

    pub fn account(&self) -> &str {
        if self.provider_account.is_empty() {
            self.host.rsplit_once(" as ").map_or("", |(_, name)| name)
        } else {
            &self.provider_account
        }
    }

    fn flags(&self) -> i64 {
        use flags::*;
        let auxiliary = matches!(self.source.as_str(), "probe" | "mcp" | "search");
        let mut mask = 0;
        for (bit, present) in [
            (REMOTE, !self.computer.is_empty()),
            (HANDED_ON, self.handed_on),
            (FAILED, self.failed()),
            (RETRIED, self.tries > 1 && !self.failed()),
            (LOOP, self.failed() && self.err_type == "reply_loop"),
            (CACHE_UNKNOWN, self.cache_not_counted()),
            (UNCOUNTED, auxiliary || self.is_rejected()),
            (
                QUIET,
                auxiliary && self.kind == "model_list" && self.status >= 200 && !self.failed(),
            ),
            (MEASURED, self.up_bytes > 0 && self.up_parts.is_some()),
        ] {
            if present {
                mask |= bit;
            }
        }
        mask
    }
}

// Keep the large JSON off the aggregate scan. Details are immutable and an
// end offset includes the newline, so even two identical rows are distinct.
const V1: &str = "
    CREATE TABLE ledger (singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                         prefix INTEGER NOT NULL CHECK(prefix>=0)) STRICT;
    CREATE TABLE calls (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        sec INTEGER NOT NULL, nano INTEGER NOT NULL, flags INTEGER NOT NULL,
        provider TEXT NOT NULL, account TEXT NOT NULL, model TEXT NOT NULL,
        served TEXT NOT NULL, agent TEXT NOT NULL, caller_key TEXT NOT NULL,
        provider_key TEXT NOT NULL, session TEXT NOT NULL, upstream TEXT NOT NULL,
        source TEXT NOT NULL, route_id INTEGER NOT NULL,
        input INTEGER NOT NULL, output INTEGER NOT NULL, reasoning INTEGER NOT NULL,
        cache_read INTEGER NOT NULL, cache_write INTEGER NOT NULL, cache_1h INTEGER NOT NULL,
        ttft INTEGER, decode_ms INTEGER, decode_out INTEGER, credits REAL, cost REAL,
        up INTEGER NOT NULL, down INTEGER NOT NULL, saved INTEGER NOT NULL,
        system INTEGER NOT NULL, tools INTEGER NOT NULL, images INTEGER NOT NULL
    ) STRICT;
    CREATE TABLE details (id INTEGER PRIMARY KEY REFERENCES calls(id) ON DELETE CASCADE,
                         line TEXT NOT NULL CHECK(json_valid(line)),
                         end_byte INTEGER NOT NULL UNIQUE) STRICT;
    CREATE INDEX by_time ON calls(sec, nano, id);
    CREATE INDEX by_provider ON calls(provider, sec, nano, id);
    CREATE INDEX by_key ON calls(caller_key, sec, nano, id);
    CREATE INDEX by_session ON calls(session, sec, nano, id);";

const V2: &str = "
    ALTER TABLE calls ADD COLUMN app TEXT NOT NULL DEFAULT '';
    ALTER TABLE calls ADD COLUMN account_id TEXT NOT NULL DEFAULT '';
    CREATE INDEX by_account ON calls(account_id, sec, nano, id);";

pub(crate) fn connect(path: &Path, write: bool) -> Result<Connection, Error> {
    let mode = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let db = Connection::open_with_flags(path, mode | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    db.busy_timeout(WAIT)?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY;",
    )?;
    Ok(db)
}

pub(super) fn open(dir: &Path) -> Result<Connection, Error> {
    // Serialize first creation and WAL negotiation, including on Windows.
    let init = FileLock::take(&dir.join("usage.init.lock"), WAIT)?;
    if !init.cross_process() {
        return Err(Error::Invalid("usage initialization requires file locking"));
    }
    // The lock creates the directory on first use. Narrow it before SQLite
    // can create its own WAL and shared-memory files, including on upgrades.
    #[cfg(windows)]
    crate::fs_store::protect_directory(dir)?;
    let file = dir.join(FILE);
    let fresh = prepare_private(&file)?;
    let clean = !fresh && super::clean::consume(dir);
    let mut db = connect(&file, true)?;
    let app: i32 = db.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let version: i32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if !fresh && (app != APP_ID || !(1..=VERSION).contains(&version)) {
        return Err(Error::Database(format!(
            "unknown or damaged usage ledger (application {app}, version {version})"
        )));
    }
    let verify = !fresh && (!clean || version != VERSION);
    if verify {
        let check: String = db.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        if check != "ok" {
            return Err(Error::Database(check));
        }
    }
    let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
    if mode != "wal" {
        return Err(Error::Database("WAL unavailable".into()));
    }
    db.execute_batch("PRAGMA synchronous=FULL;")?;
    let writer = super::writer::SqlWriter::shared(&file);
    let _write = writer.enter();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if fresh {
        tx.execute_batch(V1)?;
        tx.execute("INSERT INTO ledger VALUES(1, 0)", [])?;
        tx.pragma_update(None, "application_id", APP_ID)?;
    }
    if version < 2 {
        tx.execute_batch(V2)?;
    }
    if version < 3 {
        tx.execute_batch("ALTER TABLE details ADD COLUMN attempts TEXT CHECK(attempts IS NULL OR json_valid(attempts))")?;
    }
    if version < 4 && !fresh {
        // Older versions only excluded auxiliary requests. Compute both
        // bits again from the persisted metadata in the same transaction.
        tx.execute_batch(&format!(
            "UPDATE calls SET flags=flags | {uncounted} FROM details d WHERE d.id=calls.id
                 AND (d.line->>'rejected' OR (provider='' AND d.line->>'status'>=400));
                 UPDATE calls SET flags=flags | {quiet} FROM details d WHERE d.id=calls.id
                 AND source IN ('probe','mcp','search') AND d.line->>'kind'='model_list'
                 AND d.line->>'status' BETWEEN 200 AND 399 AND coalesce(d.line->>'err','')='';",
            uncounted = flags::UNCOUNTED,
            quiet = flags::QUIET
        ))?;
    }
    if version < 5 {
        tx.execute_batch(export::SCHEMA)?;
        if !fresh {
            tx.execute_batch("INSERT INTO usage_export SELECT 1,prefix,prefix,
                coalesce((SELECT end_byte FROM details ORDER BY id DESC LIMIT 1),prefix) FROM ledger")?;
        }
    }
    if version < 6 {
        tx.execute_batch(super::cleared::SCHEMA)?;
    }
    if version < 7 {
        tx.execute_batch(super::reported::SCHEMA)?;
    }
    if version < 8 {
        tx.execute_batch(crate::budget::SCHEMA)?;
        if !fresh {
            tx.execute("UPDATE calls SET issuer=coalesce(d.line->>'callerIssuerId',''),
                  flags=flags | CASE WHEN coalesce(d.line->>'computer','')<>'' THEN ? ELSE 0 END
                  FROM details d WHERE calls.id=d.id AND (d.line->>'callerIssuerId' IS NOT NULL OR d.line->>'computer' IS NOT NULL)",[flags::REMOTE])?;
        }
        tx.pragma_update(None, "user_version", VERSION)?;
    }
    tx.prepare(INSERT)?;
    if verify {
        let broken: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM calls LEFT JOIN details USING(id) WHERE details.id IS NULL)
             OR EXISTS(SELECT 1 FROM details LEFT JOIN calls USING(id) WHERE calls.id IS NULL)",
            [],
            |r| r.get(0),
        )?;
        if broken {
            return Err(Error::Database("incomplete usage rows".into()));
        }
    }
    tx.commit()?;
    Ok(db)
}

const INSERT: &str = "INSERT INTO calls (
    sec,nano,flags,provider,account,model,served,agent,caller_key,provider_key,session,
    upstream,source,route_id,input,output,reasoning,cache_read,cache_write,cache_1h,
    ttft,decode_ms,decode_out,credits,cost,up,down,saved,system,tools,images,app,account_id,issuer)
    VALUES (?,?,?,?,?,?,?,?,?,?,?, ?,?,?,?,?,?,?,?,?, ?,?,?,?,?,?,?,?,?,?,?,?,?,?)";

pub(super) fn insert(db: &mut Connection, calls: &[Box<CompletedCall>]) -> Result<(), Error> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    append(&tx, calls.iter().map(AsRef::as_ref))?;
    tx.commit()?;
    Ok(())
}

/// Shared by the writer and operations that commit other state with the calls.
pub(crate) fn append<'a>(
    tx: &rusqlite::Transaction<'_>,
    calls: impl IntoIterator<Item = &'a CompletedCall>,
) -> Result<(), Error> {
    let mut offset: i64 = tx.query_row("SELECT coalesce((SELECT end_byte FROM details ORDER BY id DESC LIMIT 1),prefix) FROM ledger", [], |r| r.get(0))?;
    {
        let mut metrics = tx.prepare_cached(INSERT)?;
        let mut details =
            tx.prepare_cached("INSERT INTO details(id,line,end_byte,attempts) VALUES(?,?,?,?)")?;
        for call in calls {
            let r = call.record();
            let p = r.up_parts.unwrap_or_default();
            let ttft = (r.ttft_ms > 0 && !r.failed()).then_some(r.ttft_ms);
            metrics.execute(params![
                call.started.as_second(),
                call.started.subsec_nanosecond(),
                r.flags(),
                r.provider,
                r.account(),
                r.model,
                r.served,
                r.agent,
                r.caller_key_id,
                r.provider_key_id,
                r.session,
                r.upstream,
                r.source,
                r.route_id,
                r.input,
                r.output,
                r.reasoning,
                r.cache_read,
                r.cache_write,
                r.cache_write_1h,
                ttft,
                call.decode.map(|d| d.ms),
                call.decode.map(|d| d.tokens),
                r.credits,
                r.cost,
                r.up_bytes,
                r.down_bytes,
                r.image_files_saved,
                p.system,
                p.tools,
                p.images,
                r.app,
                r.account_id,
                r.caller_issuer_id
            ])?;
            let line = serde_json::to_string(r).map_err(|_| Error::Invalid("usage record"))?;
            offset = offset
                .checked_add(line.len() as i64 + 1)
                .ok_or(Error::Invalid("export length"))?;
            let attempts = if r.attempts.is_empty() {
                None
            } else {
                Some(serde_json::to_string(&r.attempts).map_err(|_| Error::Invalid("attempts"))?)
            };
            details.execute(params![tx.last_insert_rowid(), line, offset, attempts])?;
        }
    }
    Ok(())
}

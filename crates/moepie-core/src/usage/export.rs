use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use super::{Error, database::WAIT, writer::SqlWriter};
use crate::fs_store::{AppendFile, FileLock};

const LOG: &str = "usage.jsonl";
const BATCH: i64 = 512;

// Offsets stored with calls never change. An anchor maps a logical offset
// to the current file. `sent` remembers the last completed sync, so an
// external append does not make previously exported calls pending again.
pub(super) const SCHEMA: &str = "CREATE TABLE usage_export (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    logical INTEGER NOT NULL CHECK(logical>=0),
    physical INTEGER NOT NULL CHECK(physical>=0),
    sent INTEGER NOT NULL CHECK(sent>=logical)) STRICT";

#[derive(Clone, Copy)]
struct Anchor {
    logical: i64,
    physical: i64,
    sent: i64,
}

impl Anchor {
    fn save(self, db: &Connection, sql: &SqlWriter) -> Result<(), Error> {
        let _write = sql.enter();
        db.execute(
            "INSERT OR REPLACE INTO usage_export VALUES(1,?,?,?)",
            params![self.logical, self.physical, self.sent],
        )?;
        Ok(())
    }

    // Preserve even an unterminated legacy or user-supplied line verbatim.
    // Save this mapping before any append that might be interrupted.
    fn at_end(
        db: &Connection,
        file: &mut AppendFile,
        logical: i64,
        sql: &SqlWriter,
    ) -> Result<Self, Error> {
        let len = file.len()?;
        if len > 0 && !file.matches(len - 1, b"\n")? {
            file.append(b"\n")?;
        }
        file.sync()?;
        let anchor = Self {
            logical,
            physical: file.len()?,
            sent: logical,
        };
        anchor.save(db, sql)?;
        Ok(anchor)
    }

    fn position(self, end: i64) -> Result<i64, Error> {
        self.physical
            .checked_add(end - self.logical)
            .filter(|n| *n >= 0)
            .ok_or(Error::Invalid("usage offset"))
    }

    // Return the last complete row and how much of the next row is present.
    // An edit in the file's tail requires a new anchor. Older, opaque bytes
    // are outside the exporter's ownership.
    fn verified(
        self,
        db: &Connection,
        file: &mut AppendFile,
        target: i64,
    ) -> Result<Option<(i64, usize)>, Error> {
        let length = file.len()?;
        if length < self.physical || length > self.position(target)? {
            return Ok(None);
        }
        let end = self.logical + (length - self.physical);
        let last:Option<(i64,String)>=db.query_row(
            "SELECT end_byte,line FROM details WHERE end_byte>? AND end_byte<=? ORDER BY end_byte DESC LIMIT 1",
            [self.logical,end], |r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let mut offset = self.logical;
        if let Some((end, mut line)) = last {
            line.push('\n');
            let start = self.position(end)? - line.len() as i64;
            if start < self.physical || !file.matches(start, line.as_bytes())? {
                return Ok(None);
            }
            offset = end;
        }
        let kept = usize::try_from(end - offset).map_err(|_| Error::Invalid("usage offset"))?;
        if kept > 0 {
            let line: String = db.query_row(
                "SELECT line FROM details WHERE end_byte>? ORDER BY end_byte LIMIT 1",
                [offset],
                |r| r.get(0),
            )?;
            if kept > line.len()
                || !file.matches(self.position(offset)?, &line.as_bytes()[..kept])?
            {
                return Ok(None);
            }
        }
        Ok(Some((offset, kept)))
    }

    // A crash may have written whole rows after the last sync. If a user
    // then appended unrelated content, do not replay those rows either.
    fn written(self, db: &Connection, file: &mut AppendFile, target: i64) -> Result<i64, Error> {
        let length = file.len()?;
        let mut offset = self.sent;
        let mut stmt = db.prepare(
            "SELECT line,end_byte FROM details WHERE end_byte>? AND end_byte<=? ORDER BY end_byte",
        )?;
        let mut rows = stmt.query([offset, target])?;
        while let Some(row) = rows.next()? {
            let end = row.get(1)?;
            let mut line: String = row.get(0)?;
            line.push('\n');
            if self.position(end)? > length
                || !file.matches(self.position(offset)?, line.as_bytes())?
            {
                break;
            }
            offset = end;
        }
        Ok(offset)
    }
}

pub(super) fn sync(db: &Connection, dir: &Path, sql: &SqlWriter) -> Result<(), Error> {
    resume(db, dir, sql).map_err(|e| Error::Export(e.to_string()))
}

fn resume(db: &Connection, dir: &Path, sql: &SqlWriter) -> Result<(), Error> {
    // Never take this lock inside a SQL transaction. Concurrent writers can
    // keep committing while an exporter appends the frozen target.
    let lock = FileLock::take(&dir.join("usage.export.lock"), WAIT)?;
    if !lock.cross_process() {
        return Err(Error::Invalid("usage export requires file locking"));
    }
    let mut file = AppendFile::open(&dir.join(LOG))?;
    let (prefix,target):(i64,i64)=db.query_row(
        "SELECT prefix, coalesce((SELECT end_byte FROM details ORDER BY id DESC LIMIT 1),prefix) FROM ledger",
        [], |r|Ok((r.get(0)?,r.get(1)?)))?;
    let saved = db
        .query_row(
            "SELECT logical,physical,sent FROM usage_export WHERE singleton=1",
            [],
            |r| {
                Ok(Anchor {
                    logical: r.get(0)?,
                    physical: r.get(1)?,
                    sent: r.get(2)?,
                })
            },
        )
        .optional()?;
    let mut anchor = match saved {
        Some(a) if a.sent > target || a.logical < prefix => {
            return Err(Error::Invalid("usage checkpoint"));
        }
        Some(a) if file.len()? != 0 || a.physical == 0 && a.logical == prefix => a,
        _ => Anchor::at_end(db, &mut file, prefix, sql)?,
    };
    let (offset, kept) = match anchor.verified(db, &mut file, target)? {
        Some(found) => found,
        None => {
            let sent = anchor.written(db, &mut file, target)?;
            anchor = Anchor::at_end(db, &mut file, sent, sql)?;
            (sent, 0)
        }
    };
    append(db, &mut file, offset, kept, target)?;
    file.sync()?;
    if anchor.sent != target {
        anchor.sent = target;
        anchor.save(db, sql)?;
    }
    Ok(())
}

fn append(
    db: &Connection,
    file: &mut AppendFile,
    mut offset: i64,
    mut kept: usize,
    target: i64,
) -> Result<(), Error> {
    let mut next = db.prepare_cached(
        "SELECT line,end_byte FROM details WHERE end_byte>? AND end_byte<=? ORDER BY end_byte LIMIT ?")?;
    while offset < target {
        let mut bytes = Vec::new();
        let start = offset;
        {
            let mut rows = next.query(params![offset, target, BATCH])?;
            while let Some(row) = rows.next()? {
                let line: String = row.get(0)?;
                bytes.extend_from_slice(line.as_bytes());
                bytes.push(b'\n');
                offset = row.get(1)?;
                if offset - start != bytes.len() as i64 {
                    return Err(Error::Invalid("non-contiguous usage export"));
                }
            }
        }
        if kept >= bytes.len() {
            return Err(Error::Invalid("usage offset"));
        }
        file.append(&bytes[kept..])?;
        kept = 0;
    }
    Ok(())
}

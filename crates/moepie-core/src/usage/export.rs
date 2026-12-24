use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use super::{Error, database::WAIT};
use crate::fs_store::{AppendFile, FileLock};

const LOG: &str = "usage.jsonl";
const BATCH: i64 = 512;

pub(super) fn prefix(dir: &Path) -> Result<i64, Error> {
    let mut file = AppendFile::open(&dir.join(LOG))?;
    let len = file.len()?;
    if len > 0 && !file.matches(len - 1, b"\n")? {
        return Err(Error::Export("incomplete pre-existing usage.jsonl".into()));
    }
    Ok(len)
}

pub(super) fn sync(db: &Connection, dir: &Path) -> Result<(), Error> {
    resume(db, dir).map_err(|e| Error::Export(e.to_string()))
}

fn resume(db: &Connection, dir: &Path) -> Result<(), Error> {
    // A separate file lock lets the next SQLite writer commit while an
    // exporter is syncing the log. Never take it inside a SQL transaction.
    let lock = FileLock::take(&dir.join("usage.export.lock"), WAIT)?;
    if !lock.cross_process() {
        return Err(Error::Invalid("usage export requires file locking"));
    }
    let mut file = AppendFile::open(&dir.join(LOG))?;
    let length = file.len()?;
    // Freeze the target even when other writers continue to commit.
    let (prefix, target): (i64, i64) = db.query_row(
        "SELECT prefix, coalesce((SELECT end_byte FROM details ORDER BY id DESC LIMIT 1),prefix) FROM ledger",
        [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    if length < prefix || length > target {
        return Err(Error::Invalid("unexpected usage.jsonl length"));
    }
    let last: Option<(i64, String)> = db
        .query_row(
            "SELECT end_byte,line FROM details WHERE end_byte<=? ORDER BY end_byte DESC LIMIT 1",
            [length],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let mut offset = prefix;
    if let Some((end, mut line)) = last {
        line.push('\n');
        let start = end
            .checked_sub(line.len() as i64)
            .ok_or(Error::Invalid("usage offset"))?;
        if !file.matches(start, line.as_bytes())? {
            return Err(Error::Invalid("usage.jsonl tail differs from SQLite"));
        }
        offset = end;
    }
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
        // A kill may have left part of the first missing line, including
        // half a UTF-8 character. Never append that prefix a second time.
        let kept =
            usize::try_from((length - start).max(0)).map_err(|_| Error::Invalid("usage offset"))?;
        if bytes.is_empty()
            || kept >= bytes.len()
            || kept > 0 && !file.matches(start, &bytes[..kept])?
        {
            return Err(Error::Invalid("unexpected bytes in usage.jsonl"));
        }
        file.append(&bytes[kept..])?;
    }
    // A previous sync could have failed after writing the final newline.
    // Retry the sync even when there are no more bytes to append.
    file.sync()?;
    Ok(())
}

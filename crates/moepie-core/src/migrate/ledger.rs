//! Decode bounded batches twice: read-only preflight and frozen snapshot import.
use super::{
    Error, Progress, Result,
    locate::exists,
    provider::{Converted, Links},
};
use crate::usage::{CompletedCall, Record, SqliteLedger, database};
use rusqlite::Connection;
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::{
    cell::Cell,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

#[derive(Default, Debug)]
pub(super) struct Counts {
    pub calls: u64,
    pub bad: u64,
    pub input: i128,
    pub output: i128,
    pub read: i128,
    pub write: i128,
    /// For the report. Its last digits depend on the order of the calls.
    pub cost: f64,
    pub priced: u64,
    /// The amounts bit by bit, whatever their order.
    amounts: u64,
}
impl PartialEq for Counts {
    fn eq(&self, other: &Self) -> bool {
        let exact = |c: &Self| {
            let tokens = (c.input, c.output, c.read, c.write);
            (c.calls, c.bad, tokens, c.priced, c.amounts)
        };
        exact(self) == exact(other)
    }
}
impl Counts {
    fn add(&mut self, r: &Record) {
        self.calls += 1;
        self.input += i128::from(r.input);
        self.output += i128::from(r.output);
        self.read += i128::from(r.cache_read);
        self.write += i128::from(r.cache_write);
        if let Some(cost) = r.cost {
            self.cost += cost;
            self.priced += 1;
            self.amounts = self.amounts.wrapping_add(cost.to_bits());
        }
    }
}

const LINE_LIMIT: usize = 32 * 1024 * 1024;
struct Import<'a> {
    db: Option<Connection>,
    progress: &'a dyn Progress,
    links: &'a Links,
    attribution: &'a super::Attribution,
    counts: Counts,
    batch: Vec<CompletedCall>,
    bytes: usize,
    /// Tells our own failure from a damaged file when a decoder stops.
    failed: Option<Error>,
}
impl Import<'_> {
    fn row(&mut self, mut value: serde_json::Value, computer: &str, size: usize) -> Result<()> {
        if let Some(object) = value.as_object_mut() {
            object.retain(|_, v| !v.is_null());
        }
        let Ok(mut record) = serde_json::from_value::<Record>(value) else {
            self.counts.bad += 1;
            return Ok(());
        };
        if !computer.is_empty() {
            record.computer = computer.to_owned();
        }
        if let Ok(at) = record.time.parse()
            && let Some(id) = self
                .links
                .get(self.attribution.owner(&record.provider, at))
                .and_then(|m| m.get(&record.provider_key_id))
        {
            record.provider_key_id.clone_from(id);
        }
        let Ok(call) = record.recorded() else {
            self.counts.bad += 1;
            return Ok(());
        };
        self.counts.add(call.record());
        if self.db.is_some() {
            self.batch.push(call);
            self.bytes += size;
        }
        if self.batch.len() >= 512 || self.bytes >= 4 * 1024 * 1024 {
            self.flush()?;
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        if let Some(db) = &mut self.db
            && !self.batch.is_empty()
        {
            self.progress.checkpoint("ledger.begin")?;
            let tx = db.transaction().map_err(|_| Error::Usage)?;
            database::append(&tx, &self.batch).map_err(|_| Error::Usage)?;
            self.progress.checkpoint("ledger.before_commit")?;
            tx.commit().map_err(|_| Error::Usage)?;
            self.progress.checkpoint("ledger.committed")?;
            self.batch.clear();
            self.bytes = 0;
        }
        Ok(())
    }
    fn local(&mut self, path: &Path) -> Result<()> {
        if !exists(path)? {
            return Ok(());
        }
        let file = File::open(path)?;
        let total = file.metadata()?.len();
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        let mut done = 0;
        let mut next = 0;
        loop {
            line.clear();
            let n = reader
                .by_ref()
                .take(LINE_LIMIT as u64 + 1)
                .read_until(b'\n', &mut line)?;
            if n == 0 {
                break;
            }
            done += n as u64;
            if n > LINE_LIMIT {
                if !line.ends_with(b"\n") {
                    done += reader.skip_until(b'\n')? as u64;
                }
                self.counts.bad += 1;
            } else if let Ok(row) = serde_json::from_slice(&line) {
                self.row(row, "", n)?;
            } else if !line.trim_ascii().is_empty() {
                self.counts.bad += 1;
            }
            if done >= next {
                self.progress.usage(done, total);
                next = done + 1024 * 1024;
            }
        }
        if done != total {
            return Err(Error::Conflict);
        }
        self.progress.usage(total, total);
        Ok(())
    }
    fn peers(&mut self, root: &Path) -> Result<()> {
        let peers = root.join("usage-others");
        if !exists(&peers)? {
            return Ok(());
        }
        let identity = root.join("usage-computer.json");
        // 0.1.x only keeps other computers here. A damaged identity is replaced
        // there on the next start, so it is no reason to refuse the upgrade.
        let me = if exists(&identity)? {
            serde_json::from_slice::<serde_json::Value>(&fs::read(identity)?)
                .ok()
                .and_then(|parsed| parsed["id"].as_str().map(str::to_owned))
                .unwrap_or_default()
        } else {
            String::new()
        };
        for dir in sorted(&peers)? {
            let Some(id) = dir.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if id == me
                || !(8..=64).contains(&id.len())
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                continue;
            }
            // `exists` refuses a link, which could lead anywhere.
            if !exists(&dir)? || !dir.is_dir() {
                continue;
            }
            for path in sorted(&dir)? {
                if path.extension().is_some_and(|ext| ext == "json")
                    && exists(&path)?
                    && path.is_file()
                {
                    self.day(id, &path)?;
                }
            }
        }
        Ok(())
    }

    fn day(&mut self, id: &str, path: &Path) -> Result<()> {
        let left = Cell::new(LINE_LIMIT);
        let input = Limited(BufReader::new(File::open(path)?), &left);
        let mut decoder = serde_json::Deserializer::from_reader(input);
        let read = serde::Deserializer::deserialize_map(&mut decoder, Day(self, id, &left))
            .and_then(|()| decoder.end());
        if let Some(e) = self.failed.take() {
            return Err(e);
        }
        match read {
            Err(e) if e.is_io() && left.get() > 0 => return Err(Error::Storage),
            // Another computer's copy, cut short, edited or with a record over
            // the limit. Keep the records before the damage and go on.
            Err(_) => self.counts.bad += 1,
            Ok(()) => (),
        }
        Ok(())
    }
}

/// In the order 0.1.x reads them, which also decides the IDs in the ledger.
fn sorted(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = fs::read_dir(dir)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.sort();
    Ok(paths)
}

/// Fails once a single record took more than what is left of the limit.
struct Limited<'a, R>(R, &'a Cell<usize>);
impl<R: Read> Read for Limited<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.1.get();
        if left == 0 {
            return Err(io::Error::other("record over the limit"));
        }
        let size = buf.len().min(left);
        let n = self.0.read(&mut buf[..size])?;
        self.1.set(left - n);
        Ok(n)
    }
}

// A peer day contains an array. Feed it one record at a time too.
struct Day<'a, 'b>(&'a mut Import<'b>, &'a str, &'a Cell<usize>);
impl<'de> Visitor<'de> for Day<'_, '_> {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a shared usage day")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            if key == "calls" {
                map.next_value_seed(Calls(self.0, self.1, self.2))?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

struct Calls<'a, 'b>(&'a mut Import<'b>, &'a str, &'a Cell<usize>);
impl<'de> DeserializeSeed<'de> for Calls<'_, '_> {
    type Value = ();
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_any(self)
    }
}
impl<'de> Visitor<'de> for Calls<'_, '_> {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a list of calls")
    }
    fn visit_unit<E: serde::de::Error>(self) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
        self.2.set(LINE_LIMIT);
        while let Some(row) = seq.next_element()? {
            let size = LINE_LIMIT - self.2.replace(LINE_LIMIT);
            if let Err(e) = self.0.row(row, self.1, size) {
                self.0.failed = Some(e);
                return Err(serde::de::Error::custom("import stopped"));
            }
        }
        Ok(())
    }
}

pub(super) fn scan(
    root: &Path,
    v2: Option<&Path>,
    config: &Converted,
    progress: &dyn Progress,
) -> Result<Counts> {
    let db = if let Some(dir) = v2 {
        progress.checkpoint("ledger.create")?;
        let ledger = SqliteLedger::open(dir).map_err(|_| Error::Usage)?;
        for mark in &config.clears {
            let at = jiff::Timestamp::from_millisecond(mark.at)
                .map_err(|_| Error::Config("settings.json"))?;
            ledger
                .clear_usage(&mark.provider, &mark.model, at)
                .map_err(|_| Error::Usage)?;
        }
        let path = ledger.database_path().to_owned();
        ledger.close().map_err(|_| Error::Usage)?;
        Some(database::connect(&path, true).map_err(|_| Error::Usage)?)
    } else {
        None
    };
    let mut job = Import {
        db,
        links: &config.links,
        attribution: &config.attribution,
        progress,
        batch: Vec::new(),
        bytes: 0,
        counts: Counts::default(),
        failed: None,
    };
    let log = root.join("usage.jsonl");
    job.local(&log)?;
    job.peers(root)?;
    job.flush()?;
    if let Some(db) = job.db {
        // v8 cumulative offsets refer to normalized rows. The compatibility
        // prefix can include bad lines, omit remote calls or end mid-line.
        let physical = if exists(&log)? {
            fs::metadata(&log)?.len()
        } else {
            0
        };
        progress.checkpoint("ledger.anchor")?;
        let physical = i64::try_from(physical).map_err(|_| Error::Usage)?;
        // The first export must start after all imported calls, even when the
        // only source was a peer day and the local export is still empty.
        let mut db = db;
        let tx = db.transaction().map_err(|_| Error::Usage)?;
        tx.execute(
            "UPDATE ledger SET prefix=coalesce((SELECT max(end_byte) FROM details),0)",
            [],
        )
        .map_err(|_| Error::Usage)?;
        // If the last line has no delimiter, ask 6a to establish an anchor at
        // EOF on its next open. It supplies exactly one separator before append.
        let mut end = physical;
        if physical > 0 {
            use std::io::{Seek, SeekFrom};
            let mut input = File::open(&log)?;
            input.seek(SeekFrom::End(-1))?;
            let mut byte = [0];
            input.read_exact(&mut byte)?;
            if byte[0] != b'\n' {
                end = physical.checked_add(1).ok_or(Error::Usage)?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO usage_export SELECT 1,prefix,?1,prefix FROM ledger",
            [end],
        )
        .map_err(|_| Error::Usage)?;
        tx.commit().map_err(|_| Error::Usage)?;
    }
    Ok(job.counts)
}

pub(super) fn verify(dir: &Path, expected: &Counts) -> Result<()> {
    let ledger = SqliteLedger::open(dir).map_err(|_| Error::Usage)?;
    let db = database::connect(ledger.database_path(), false).map_err(|_| Error::Usage)?;
    let mut query = db
        .prepare("SELECT line FROM details JOIN calls USING(id) ORDER BY id")
        .map_err(|_| Error::Usage)?;
    let mut rows = query.query([]).map_err(|_| Error::Usage)?;
    let mut actual = Counts {
        bad: expected.bad,
        ..Counts::default()
    };
    while let Some(row) = rows.next().map_err(|_| Error::Usage)? {
        let line: String = row.get(0).map_err(|_| Error::Usage)?;
        actual.add(&serde_json::from_str(&line).map_err(|_| Error::Verify)?);
    }
    drop(rows);
    drop(query);
    drop(db);
    ledger.close().map_err(|_| Error::Usage)?;
    if actual != *expected {
        return Err(Error::Verify);
    }
    Ok(())
}

//! A private v2 journal and read-only compatibility for the five Go files.
use super::{
    Answer, Candidate, FailureReason, LegacySite, LegacyTag, Mode, Outcome, Policy, Reading,
    Record, Route, valid_digest,
};
use crate::{
    clock::Timestamp,
    fs_store::{self, FileLock},
    plugins::rpc::CheckinOutcome,
    quotas::{optional_time, time},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

const VERSION: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum File {
    Current,
    WorkBuddy,
    Trae,
    MiniMax,
    Qoder,
    Plugin,
}

impl File {
    const OLD: [Self; 5] = [
        Self::WorkBuddy,
        Self::Trae,
        Self::MiniMax,
        Self::Qoder,
        Self::Plugin,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Current => "checkins.json",
            Self::WorkBuddy => "workbuddy-checkin.json",
            Self::Trae => "trae-checkin.json",
            Self::MiniMax => "minimax-checkin.json",
            Self::Qoder => "qoder-checkin.json",
            Self::Plugin => "plugin-checkin.json",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("check-in state is unreadable ({0:?})")]
    Unreadable(File),
    #[error("check-in state has an unsupported version")]
    Version,
    #[error("another check-in or check-in writer is active")]
    Busy,
    #[error("check-in state lock is unavailable")]
    Lock,
    #[error("check-in state changed during the attempt")]
    Conflict,
    #[error("could not save check-in state")]
    Write,
    #[error("invalid check-in result")]
    InvalidAnswer,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Database {
    version: u8,
    rows: BTreeMap<String, Record>,
    // Only old plugin display-key tags go here. Once their result has been
    // assigned, changing the inventory order must never assign it again.
    adopted_display: BTreeSet<String>,
    #[serde(skip)]
    present: bool,
}

impl Default for Database {
    fn default() -> Self {
        Self {
            version: VERSION,
            rows: BTreeMap::new(),
            adopted_display: BTreeSet::new(),
            present: false,
        }
    }
}

impl Database {
    fn read(path: &Path) -> Result<Self, Error> {
        let file = File::Current;
        let Some(bytes) = read(path, file)? else {
            return Ok(Self::default());
        };
        let mut db: Self = serde_json::from_slice(&bytes).map_err(|_| Error::Unreadable(file))?;
        if db.version != VERSION {
            return Err(Error::Version);
        }
        if db
            .rows
            .iter()
            .any(|(key, row)| !valid_digest(key) || !row.valid())
            || db.adopted_display.iter().any(|tag| !valid_digest(tag))
        {
            return Err(Error::Unreadable(file));
        }
        db.present = true;
        Ok(db)
    }

    fn adopt_display(&mut self, old: &OldRows, candidate: &Candidate) -> bool {
        let Some(alias) = &candidate.display else {
            return false;
        };
        let Some(row) = old.get(&alias.tag) else {
            return false;
        };
        if !self.adopted_display.insert(alias.tag.0.clone()) {
            return false;
        }
        if !old.contains_key(&alias.heir_exact) {
            self.rows
                .entry(alias.heir_key.clone())
                .or_insert_with(|| row.clone());
        }
        true
    }
}

type OldRows = HashMap<LegacyTag, Record>;

#[derive(Deserialize)]
struct OldRow {
    day: String,
    #[serde(with = "time")]
    at: Timestamp,
    outcome: Outcome,
    #[serde(default)]
    credit: f64,
    #[serde(default)]
    streak: i64,
    #[serde(default, with = "optional_time")]
    until: Option<Timestamp>,
    #[serde(default)]
    offline: bool,
    #[serde(default)]
    tries: i64,
    #[serde(default, with = "optional_time")]
    claimed: Option<Timestamp>,
}

impl From<OldRow> for Record {
    fn from(row: OldRow) -> Self {
        let offline = row.offline && row.outcome == Outcome::Standard(CheckinOutcome::Failed);
        Self {
            day: row.day,
            at: row.at,
            answer: Answer {
                outcome: row.outcome,
                credit: row.credit,
                streak: row.streak,
                until: old_time(row.until),
                failure: offline.then_some(FailureReason::Unanswered),
            },
            tries: if offline {
                u32::try_from(row.tries.max(0)).unwrap_or(u32::MAX)
            } else {
                0
            },
            claimed: old_time(row.claimed),
        }
    }
}

fn old_time(value: Option<Timestamp>) -> Option<Timestamp> {
    static ZERO: std::sync::LazyLock<Timestamp> =
        std::sync::LazyLock::new(|| "0001-01-01T00:00:00Z".parse().expect("Go zero time"));
    value.filter(|at| at != &*ZERO)
}

fn read(path: &Path, file: File) -> Result<Option<Vec<u8>>, Error> {
    fs_store::read_regular(path)
        .map(|found| found.map(|(bytes, _)| bytes))
        .map_err(|_| Error::Unreadable(file))
}

fn read_old(path: &Path, file: File) -> Result<OldRows, Error> {
    let Some(bytes) = read(path, file)? else {
        return Ok(OldRows::new());
    };
    let raw: BTreeMap<String, OldRow> =
        serde_json::from_slice(&bytes).map_err(|_| Error::Unreadable(file))?;
    raw.into_iter()
        .map(|(key, old)| {
            let row = Record::from(old);
            if !row.valid() {
                return Err(Error::Unreadable(file));
            }
            Ok((LegacyTag::of_old_key(&key), row))
        })
        .collect()
}

fn find<'a>(
    db: Option<&'a Database>,
    old: Option<&'a OldRows>,
    candidate: &Candidate,
) -> Option<&'a Record> {
    if let Some(row) = db.and_then(|db| db.rows.get(&candidate.key)) {
        return Some(row);
    }
    let old = old?;
    old.get(&candidate.exact).or_else(|| {
        let alias = candidate.display.as_ref()?;
        if candidate.key == alias.heir_key
            && db.is_none_or(|db| !db.adopted_display.contains(&alias.tag.0))
        {
            old.get(&alias.tag)
        } else {
            None
        }
    })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Last<T>(Mutex<(u64, Option<Arc<T>>)>);

impl<T> Default for Last<T> {
    fn default() -> Self {
        Self(Mutex::new((0, None)))
    }
}

impl<T> Last<T> {
    fn fresh(&self, load: impl FnOnce() -> Result<T, Error>) -> Result<Arc<T>, Error> {
        let revision = lock(&self.0).0;
        let value = Arc::new(load()?);
        let mut last = lock(&self.0);
        if last.0 == revision {
            *last = (revision.wrapping_add(1), Some(Arc::clone(&value)));
        }
        Ok(value)
    }

    fn get(&self) -> Option<Arc<T>> {
        lock(&self.0).1.clone()
    }

    fn saved(&self, value: Arc<T>) {
        let mut last = lock(&self.0);
        *last = (last.0.wrapping_add(1), Some(value));
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum FlightKey {
    Slot(crate::accounts::AccountKey),
    Legacy(LegacySite, LegacyTag),
}

struct Inner {
    path: PathBuf,
    lock_path: PathBuf,
    legacy_root: PathBuf,
    main: Last<Database>,
    legacy: [Last<OldRows>; 5],
    active: Mutex<HashSet<FlightKey>>,
}

struct Flight {
    store: Store,
    keys: Vec<FlightKey>,
}

impl Flight {
    fn take(store: &Store, candidate: &Candidate) -> Result<Self, Error> {
        let mut keys = vec![FlightKey::Slot(candidate.target.key.clone())];
        if let Route::Legacy(site) = candidate.route {
            keys.push(FlightKey::Legacy(site, candidate.exact.clone()));
        }
        let mut active = lock(&store.0.active);
        if keys.iter().any(|key| active.contains(key)) {
            return Err(Error::Busy);
        }
        active.extend(keys.iter().cloned());
        Ok(Self {
            store: store.clone(),
            keys,
        })
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        let mut active = lock(&self.store.0.active);
        for key in &self.keys {
            active.remove(key);
        }
    }
}

/// Open one handle per data root and share its clones between all triggers.
/// The methods that touch disk are blocking.
#[derive(Clone)]
pub struct Store(Arc<Inner>);

pub struct Shown {
    pub reading: Option<Reading>,
    pub problem: Option<Error>,
}

pub enum Begin {
    Skipped,
    Cached(Reading),
    Run(Box<Attempt>),
}

pub struct Completed {
    pub reading: Reading,
    pub saved: Result<(), Error>,
}

pub struct Attempt {
    candidate: Candidate,
    at: Timestamp,
    before: Option<Record>,
    direct: Option<Record>,
    flight: Flight,
}

impl Store {
    pub fn new(data_root: &Path, legacy_root: &Path) -> Self {
        let dir = data_root.join("v2");
        Self(Arc::new(Inner {
            path: dir.join(File::Current.name()),
            lock_path: dir.join("checkins.lock"),
            legacy_root: legacy_root.into(),
            main: Last::default(),
            legacy: std::array::from_fn(|_| Last::default()),
            active: Mutex::default(),
        }))
    }

    fn main(&self) -> Result<Arc<Database>, Error> {
        self.0.main.fresh(|| Database::read(&self.0.path))
    }

    fn legacy_cache(&self, file: File) -> &Last<OldRows> {
        let index = File::OLD
            .iter()
            .position(|&old| old == file)
            .expect("old file");
        &self.0.legacy[index]
    }

    fn old(&self, file: File) -> Result<Arc<OldRows>, Error> {
        self.legacy_cache(file)
            .fresh(|| read_old(&self.0.legacy_root.join(file.name()), file))
    }

    fn writer(&self) -> Result<FileLock, Error> {
        let guard =
            FileLock::take(&self.0.lock_path, Duration::from_secs(2)).map_err(
                |error| match error.kind() {
                    ErrorKind::TimedOut => Error::Busy,
                    _ => Error::Lock,
                },
            )?;
        if !guard.cross_process() {
            return Err(Error::Lock);
        }
        Ok(guard)
    }

    // Caller holds the writer lock and has just read the primary.
    fn save(&self, mut db: Database) -> Result<Arc<Database>, Error> {
        let mut bytes = serde_json::to_vec_pretty(&db).map_err(|_| Error::Write)?;
        bytes.push(b'\n');
        let result = if db.present {
            fs_store::replace_private(&self.0.path, &bytes, None)
        } else {
            fs_store::create_private(&self.0.path, &bytes)
        };
        result.map_err(|error| match error.kind() {
            ErrorKind::AlreadyExists => Error::Conflict,
            _ => Error::Write,
        })?;
        db.present = true;
        let db = Arc::new(db);
        self.0.main.saved(Arc::clone(&db));
        Ok(db)
    }

    pub fn shown(&self, candidate: &Candidate) -> Shown {
        let file = candidate.route.file();
        let db = self.main();
        let old = self.old(file);
        let problem = db.as_ref().err().or_else(|| old.as_ref().err()).copied();
        let db = db.ok().or_else(|| self.0.main.get());
        let old = old.ok().or_else(|| self.legacy_cache(file).get());
        Shown {
            reading: find(db.as_deref(), old.as_deref(), candidate)
                .map(|row| row.reading(candidate, false)),
            problem,
        }
    }

    pub fn begin(
        &self,
        candidate: &Candidate,
        policy: &Policy,
        mode: Mode,
        now: Timestamp,
    ) -> Result<Begin, Error> {
        if !candidate.eligible(policy, mode) {
            return Ok(Begin::Skipped);
        }
        let flight = Flight::take(self, candidate)?;
        // The file lock covers only the local file transaction. The returned
        // attempt owns a reservation, with no mutex guard or file lock.
        let _writer = self.writer()?;
        let mut db = self.main()?;
        let old = self.old(candidate.route.file())?;
        if candidate.display.is_some() {
            let mut next = (*db).clone();
            if next.adopt_display(&old, candidate) {
                db = self.save(next)?;
            }
        }
        let before = find(Some(&db), Some(&old), candidate);
        if let Some(row) = before.filter(|row| row.settled(now, mode, candidate.cadence())) {
            return Ok(Begin::Cached(row.reading(candidate, false)));
        }
        Ok(Begin::Run(Box::new(Attempt {
            candidate: candidate.clone(),
            at: now,
            before: before.cloned(),
            direct: db.rows.get(&candidate.key).cloned(),
            flight,
        })))
    }

    fn commit(&self, attempt: &Attempt, row: &Record) -> Result<(), Error> {
        let _writer = self.writer()?;
        let db = self.main()?;
        let candidate = &attempt.candidate;
        let old = self.old(candidate.route.file())?;
        if db.rows.get(&candidate.key) != attempt.direct.as_ref()
            || find(Some(&db), Some(&old), candidate) != attempt.before.as_ref()
        {
            return Err(Error::Conflict);
        }
        let mut next = (*db).clone();
        next.rows.insert(candidate.key.clone(), row.clone());
        self.save(next)?;
        Ok(())
    }
}

impl Attempt {
    pub fn candidate(&self) -> &Candidate {
        &self.candidate
    }

    /// Commit a result once, following the caller's current binding check.
    /// Dropping the attempt abandons it and releases the reservation.
    pub fn finish(self, answer: Answer) -> Result<Completed, Error> {
        if !answer.valid() {
            return Err(Error::InvalidAnswer);
        }
        let row = Record::from_attempt(self.at, answer, self.before.as_ref());
        let saved = self.flight.store.commit(&self, &row);
        Ok(Completed {
            reading: row.reading(&self.candidate, true),
            saved,
        })
    }
}

#[cfg(test)]
#[path = "../../../../../tests/unit-rust/src/private/checkin_state.rs"]
mod tests;

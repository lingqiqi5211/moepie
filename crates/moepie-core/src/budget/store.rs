use super::{
    Account, Denied, Estimate, Period, Scope, Status,
    spend::{self, Cache},
};
use crate::{
    fs_store::FileLock,
    pricing::PriceLookup,
    usage::{CompletedCall, Error, SqliteLedger, database},
};
use jiff::{Timestamp, tz::TimeZone};
use rusqlite::{Connection, TransactionBehavior, params};
use std::{
    io,
    sync::{
        Mutex,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

pub(crate) const SCHEMA: &str = "
    ALTER TABLE calls ADD COLUMN issuer TEXT NOT NULL DEFAULT '';
    CREATE INDEX by_issuer ON calls(issuer,sec,nano,id) WHERE issuer<>'';
    CREATE TABLE usage_holds (
        owner INTEGER NOT NULL, ticket INTEGER NOT NULL,
        kind INTEGER NOT NULL, subject TEXT NOT NULL, sec INTEGER NOT NULL, nano INTEGER NOT NULL,
        tokens INTEGER NOT NULL CHECK(tokens>=0), cost REAL NOT NULL CHECK(cost>=0),
        PRIMARY KEY(owner,ticket,kind,subject,sec,nano)
    ) STRICT, WITHOUT ROWID;
    CREATE INDEX by_window ON usage_holds(kind,subject,sec,nano);";

// Reusable owner slots are protected by OS file locks. No clock-based lease
// can expire a long stream. A dead process loses its lock, so a surviving or
// restarted gateway can remove only that process's unfinished reservations.
fn slot(ledger: &SqliteLedger, owner: i64) -> Result<Option<FileLock>, Error> {
    let path = ledger
        .database_path()
        .with_file_name(format!("usage.hold.{owner}.lock"));
    match FileLock::take(&path, Duration::ZERO) {
        Ok(lock) if lock.cross_process() => Ok(Some(lock)),
        Ok(_) => Err(Error::Invalid("budget requires file locking")),
        Err(e) if e.kind() == io::ErrorKind::TimedOut => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub struct Limiter<'a> {
    ledger: &'a SqliteLedger,
    cache: Cache,
    owner: i64,
    _lock: FileLock,
    next: AtomicI64,
    cancelled: Mutex<Vec<i64>>,
    busy_wait: Option<Duration>,
}

#[derive(Clone, Copy)]
struct Check {
    status: Status,
    kind: i32,
    output: i64,
}

impl<'a> Limiter<'a> {
    pub fn new(ledger: &'a SqliteLedger) -> Result<Self, Error> {
        for owner in 1..=1024 {
            if let Some(lock) = slot(ledger, owner)? {
                let db = database::connect(ledger.database_path(), true)?;
                let _write = ledger.write_guard();
                db.execute("DELETE FROM usage_holds WHERE owner=?", [owner])?;
                return Ok(Self {
                    ledger,
                    cache: Cache::default(),
                    owner,
                    _lock: lock,
                    next: AtomicI64::new(1),
                    cancelled: Mutex::default(),
                    busy_wait: None,
                });
            }
        }
        Err(Error::Invalid("no available budget owner"))
    }

    /// Limit SQLite lock contention for a shared request worker. Startup and
    /// callers that do not opt in retain the ledger's normal timeout.
    pub fn with_busy_timeout(mut self, wait: Duration) -> Self {
        self.busy_wait = Some(wait);
        self
    }

    fn connect(&self) -> Result<Connection, Error> {
        let db = database::connect(self.ledger.database_path(), true)?;
        if let Some(wait) = self.busy_wait {
            db.busy_timeout(wait)?;
        }
        Ok(db)
    }

    fn open(&self) -> Result<(Connection, std::sync::MutexGuard<'_, ()>), Error> {
        let mut db = self.connect()?;
        db.execute_batch("PRAGMA synchronous=FULL")?;
        let write = self.ledger.write_guard();
        match self.ledger.health() {
            Ok(()) | Err(Error::Export(_)) => (),
            Err(e) => return Err(e),
        }
        self.retry_cancellations(&mut db)?;
        Ok((db, write))
    }

    // Commit these deletes independently. A later denial rolls back admission,
    // and must not bring back an abandoned ticket we have already forgotten.
    fn retry_cancellations(&self, db: &mut Connection) -> Result<(), Error> {
        let mut tickets = self.cancelled.lock().unwrap_or_else(|e| e.into_inner());
        if !tickets.is_empty() {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for ticket in tickets.iter() {
                tx.execute(
                    "DELETE FROM usage_holds WHERE owner=? AND ticket=?",
                    params![self.owner, ticket],
                )?;
            }
            tx.commit()?;
            tickets.clear();
        }
        Ok(())
    }

    fn reap(&self, db: &Connection) -> Result<(), Error> {
        let mut owners = db.prepare("SELECT DISTINCT owner FROM usage_holds WHERE owner<>?")?;
        let stale = owners
            .query_map([self.owner], |row| row.get::<_, i64>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        for id in stale {
            if let Some(_lease) = slot(self.ledger, id)? {
                db.execute("DELETE FROM usage_holds WHERE owner=?", [id])?;
            }
        }
        Ok(())
    }
}
struct BudgetTime<'a> {
    now: Timestamp,
    zone: &'a TimeZone,
}

impl Cache {
    fn checks(
        &self,
        db: &Connection,
        prices: &std::sync::Arc<dyn PriceLookup>,
        account: Account<'_>,
        time: BudgetTime<'_>,
    ) -> Result<Vec<Check>, Error> {
        if account.id.is_empty() {
            return Err(Error::Invalid("empty budget identity"));
        }
        let mut checks = Vec::new();
        for &limit in account.limits.as_slice() {
            // A key shares a single reservation between coincident windows.
            // Provider budgets keep independent day, week and month holds.
            let kind = match account.scope {
                Scope::Key => 0,
                Scope::Provider if limit.tokens > 0 || limit.since.is_some() => {
                    return Err(Error::Invalid("provider budgets require calendar amounts"));
                }
                Scope::Provider => match limit.period {
                    Period::Day => 1,
                    Period::Week => 2,
                    Period::Month => 3,
                    _ => return Err(Error::Invalid("provider budget period")),
                },
            };
            let window = limit.window(time.now, time.zone)?;
            let start = window.start;
            let sum = self.read(db, prices, account, start)?;
            let (in_flight, reserved, reserved_cost): (i64, i64, f64) = db.query_row(
                "SELECT count(*),coalesce(sum(tokens),0),coalesce(sum(cost),0) FROM usage_holds
                 WHERE kind=? AND subject=? AND sec=? AND nano=?",
                params![
                    kind,
                    account.id,
                    start.as_second(),
                    start.subsec_nanosecond()
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            if !reserved_cost.is_finite() {
                return Err(Error::Invalid("reservation amount"));
            }
            let tokens = if limit.cache_reads {
                spend::add(sum.tokens, sum.reads)?
            } else {
                sum.tokens
            };
            let status = Status {
                limit,
                window,
                calls: sum.calls,
                tokens,
                cost: sum.cost,
                unpriced: sum.unpriced,
                in_flight,
                reserved,
                reserved_cost,
            };
            checks.push(Check {
                status,
                kind,
                output: sum.output,
            });
        }
        Ok(checks)
    }
}
impl SqliteLedger {
    /// Report committed usage and all outstanding holds in the same SQLite
    /// snapshot. Only the admission worker may acquire or reap owner slots.
    pub fn budget_status(
        &self,
        account: Account<'_>,
        now: Timestamp,
        zone: &TimeZone,
    ) -> Result<Vec<Status>, Error> {
        let mut db = database::connect(self.database_path(), false)?;
        let tx = db.transaction()?;
        let checks = Cache::default().checks(
            &tx,
            &self.snapshot()?.prices,
            account,
            BudgetTime { now, zone },
        )?;
        Ok(checks.into_iter().map(|c| c.status).collect())
    }
}
impl<'a> Limiter<'a> {
    pub fn status(
        &self,
        account: Account<'_>,
        now: Timestamp,
        zone: &TimeZone,
    ) -> Result<Vec<Status>, Error> {
        let (mut db, _write) = self.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.reap(&tx)?;
        let checks = self.cache.checks(
            &tx,
            &self.ledger.snapshot()?.prices,
            account,
            BudgetTime { now, zone },
        )?;
        tx.commit()?;
        Ok(checks.into_iter().map(|c| c.status).collect())
    }

    /// Supply the access check's result intact. Only a successful read of
    /// an empty policy is unlimited. Test all caps before taking this hold:
    /// the request which crosses a cap may finish, as in 0.1.17.
    pub fn reserve(
        &self,
        accounts: Result<&[Account<'_>], Error>,
        estimate: Estimate<'_>,
        now: Timestamp,
        zone: &TimeZone,
    ) -> Result<Reservation<'_>, Denied> {
        let accounts = accounts?;
        let view = self.ledger.snapshot()?;
        let rate = if accounts
            .iter()
            .any(|a| a.limits.as_slice().iter().any(|l| l.cost > 0.))
        {
            estimate.per_token(&*view.prices, now)?
        } else {
            0.
        };
        let (mut db, _write) = self.open()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.reap(&tx)?;
        let ticket = self.next.fetch_add(1, Ordering::Relaxed);
        let mut rows = 0;
        for &account in accounts {
            let checks = self
                .cache
                .checks(&tx, &view.prices, account, BudgetTime { now, zone })?;
            if let Some(held) = checks.iter().filter(|c| c.status.held()).reduce(|a, b| {
                if b.status.window.reset > a.status.window.reset {
                    b
                } else {
                    a
                }
            }) {
                return Err(Denied::Exhausted {
                    scope: account.scope,
                    id: account.id.to_owned(),
                    status: Box::new(held.status),
                });
            }
            let holds = holds(&checks, estimate.input(), rate)?;
            for h in holds {
                rows+=tx.execute("INSERT INTO usage_holds(owner,ticket,kind,subject,sec,nano,tokens,cost) VALUES(?,?,?,?,?,?,?,?)",
                    params![self.owner,ticket,h.kind,account.id,h.start.as_second(),h.start.subsec_nanosecond(),h.tokens,h.cost])?;
            }
        }
        tx.commit()?;
        Ok(Reservation {
            limiter: self,
            ticket,
            rows,
            state: State::Active,
        })
    }
}

struct Hold {
    kind: i32,
    start: Timestamp,
    tokens: i64,
    cost: f64,
}
fn holds(checks: &[Check], input: i64, rate: f64) -> Result<Vec<Hold>, Error> {
    let mut holds: Vec<Hold> = Vec::new();
    let mut provider_cost = input as f64 * rate;
    for c in checks {
        let s = c.status;
        let start = s.window.start;
        if c.kind != 0 {
            if s.calls > 0 {
                provider_cost = provider_cost.max(s.cost / s.calls as f64);
            }
            holds.push(Hold {
                kind: c.kind,
                start,
                tokens: 0,
                cost: 0.,
            });
            continue;
        }
        let tokens = spend::add(input, c.output.checked_div(s.calls).unwrap_or(0))?;
        let cost = if s.limit.cost <= 0. {
            0.
        } else if s.tokens > 0 && s.cost > 0. {
            tokens as f64 * s.cost / s.tokens as f64
        } else {
            tokens as f64 * rate
        };
        if let Some(h) = holds.iter_mut().find(|h| h.start == start) {
            if h.cost == 0. {
                h.cost = cost;
            }
        } else {
            holds.push(Hold {
                kind: 0,
                start,
                tokens,
                cost,
            });
        }
    }
    for h in &mut holds {
        if h.kind != 0 {
            h.cost = provider_cost;
        }
        if !h.cost.is_finite() || h.cost < 0. {
            return Err(Error::Invalid("reservation cost"));
        }
    }
    Ok(holds)
}

#[derive(PartialEq)]
enum State {
    Active,
    Failed,
    Done,
}

/// Keep alive through the stream. An abandoned request releases on drop.
/// If settlement fails, retry it explicitly. Dropping a failed settlement
/// keeps the hold until the limiter is closed to prevent unbilled admission.
#[must_use]
pub struct Reservation<'a> {
    limiter: &'a Limiter<'a>,
    ticket: i64,
    rows: usize,
    state: State,
}
impl Reservation<'_> {
    fn remove(&self, db: &Connection) -> Result<(), Error> {
        if self.state == State::Done {
            return Err(Error::Invalid("reservation already settled"));
        }
        let changed = db.execute(
            "DELETE FROM usage_holds WHERE owner=? AND ticket=?",
            params![self.limiter.owner, self.ticket],
        )?;
        if changed != self.rows {
            return Err(Error::Invalid("incomplete reservation"));
        }
        Ok(())
    }
    /// Cancel a request that did not reach the upstream. Idempotent.
    pub fn release(&mut self) -> Result<(), Error> {
        if self.state != State::Done {
            let mut db = self.limiter.connect()?;
            let _write = self.limiter.ledger.write_guard();
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            self.remove(&tx)?;
            tx.commit()?;
            self.state = State::Done;
        }
        Ok(())
    }
    /// Write the call once, removing its key hold and optional provider hold
    /// in the same commit. Do not also enqueue the call with `try_append`.
    pub fn settle(
        &mut self,
        call: &CompletedCall,
        mut provider: Option<&mut Self>,
    ) -> Result<(), Error> {
        if self.state == State::Done
            || provider
                .as_ref()
                .is_some_and(|p| p.state == State::Done || !std::ptr::eq(self.limiter, p.limiter))
        {
            return Err(Error::Invalid("unrelated or settled reservation"));
        }
        self.state = State::Failed;
        if let Some(p) = provider.as_mut() {
            p.state = State::Failed;
        }
        let ledger = self.limiter.ledger;
        let mut db = self.limiter.connect()?;
        db.execute_batch("PRAGMA synchronous=FULL")?;
        let write = ledger.write_guard();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.remove(&tx)?;
        if let Some(p) = &provider {
            p.remove(&tx)?;
        }
        database::append(&tx, [call])?;
        tx.commit()?;
        drop(write);
        self.state = State::Done;
        if let Some(p) = provider {
            p.state = State::Done;
        }
        ledger.wake_export(&db);
        Ok(())
    }
}
impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if self.state == State::Active && self.release().is_err() {
            self.limiter
                .cancelled
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(self.ticket);
        }
    }
}

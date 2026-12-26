use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use rusqlite::Connection;

use super::{CompletedCall, Error, database, export};

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/usage_writer.rs"]
mod tests;

const CAPACITY: usize = 4096;
const BATCH: usize = 512;
const CLOSE_WAIT: Duration = Duration::from_secs(5);
const BUSY_WAIT: Duration = Duration::from_millis(250);

#[derive(Debug, thiserror::Error)]
#[error("usage shutdown: {unwritten} accepted calls not committed: {cause}")]
pub struct CloseError {
    /// Excludes committed calls still awaiting export and rejected attempts to enqueue.
    pub unwritten: usize,
    #[source]
    pub cause: Error,
}

enum Message {
    Call(Box<CompletedCall>),
    Export,
    Flush(mpsc::Sender<Result<(), Error>>),
}

// A reporting view can precede creation of the database and its parents.
// Resolve links before processing the missing suffix, including on macOS
// where a temporary directory itself can be reached through a symlink.
fn writer_key(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        let dir = if ancestor.as_os_str().is_empty() {
            Path::new(".")
        } else {
            ancestor
        };
        let Ok(mut key) = dir.canonicalize() else {
            continue;
        };
        for part in path.strip_prefix(ancestor).expect("ancestor").components() {
            if part == std::path::Component::ParentDir {
                key.pop();
            } else {
                key.push(part);
            }
        }
        // Windows canonicalizes only the portion that exists, so case-fold
        // the entire comparison key. The original path is used for all I/O.
        #[cfg(windows)]
        if let Some(name) = key.to_str() {
            return PathBuf::from(name.to_lowercase());
        }
        return key;
    }
    std::path::absolute(path).unwrap_or_else(|_| path.to_owned())
}

// Serialize writes to one database before SQLite starts its short busy timer.
// Never take this across JSONL I/O, queue operations or retry delays.
#[derive(Default)]
pub(super) struct SqlWriter(Mutex<()>);
impl SqlWriter {
    pub(super) fn shared(path: &Path) -> Arc<Self> {
        // No filesystem calls or waits on a database while holding the registry lock.
        // Reclaim dead entries on the next lookup, including short-lived reporting views.
        static WRITERS: Mutex<BTreeMap<PathBuf, Weak<SqlWriter>>> = Mutex::new(BTreeMap::new());
        let key = writer_key(path);
        let mut writers = WRITERS.lock().unwrap_or_else(PoisonError::into_inner);
        writers.retain(|_, writer| writer.strong_count() != 0);
        if let Some(writer) = writers.get(&key).and_then(Weak::upgrade) {
            return writer;
        }
        let writer = Arc::new(Self::default());
        writers.insert(key, Arc::downgrade(&writer));
        writer
    }

    pub(super) fn enter(&self) -> std::sync::MutexGuard<'_, ()> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
struct Health {
    sql: Arc<SqlWriter>,
    failed: OnceLock<String>,
    retrying: Mutex<Option<String>>,
    closing: OnceLock<(Instant, Duration)>,
    outstanding: AtomicUsize,
    export: Mutex<Option<String>>,
}

impl Health {
    fn for_database(path: &Path) -> Arc<Self> {
        Arc::new(Self {
            sql: SqlWriter::shared(path),
            ..Self::default()
        })
    }

    fn pending(&self) -> Result<(), Error> {
        if let Some(error) = self
            .retrying
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            return Err(Error::Retry(error));
        }
        Ok(())
    }

    fn remaining(&self) -> Option<Duration> {
        self.closing
            .get()
            .map(|(start, limit)| limit.saturating_sub(start.elapsed()))
    }

    fn commit(&self, db: &mut Connection, batch: &[Box<CompletedCall>]) -> Result<(), Error> {
        let mut pause = Duration::from_millis(20);
        loop {
            if let Some(left) = self.remaining() {
                db.busy_timeout(BUSY_WAIT.min(left))?;
            }
            let result = {
                let _write = self.sql.enter();
                database::insert(db, batch)
            };
            match result {
                Ok(()) => {
                    self.outstanding.fetch_sub(batch.len(), Ordering::Relaxed);
                    *self.retrying.lock().unwrap_or_else(PoisonError::into_inner) = None;
                    return Ok(());
                }
                Err(Error::Retry(message)) => {
                    let left = self.remaining().unwrap_or(Duration::MAX);
                    if left.is_zero() {
                        return Err(Error::Retry(message));
                    }
                    *self.retrying.lock().unwrap_or_else(PoisonError::into_inner) = Some(message);
                    thread::sleep(pause.min(left));
                    pause = (pause * 2).min(Duration::from_millis(500));
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn sync(&self, db: &Connection, dir: &Path) -> Result<(), Error> {
        let result = export::sync(db, dir, &self.sql);
        *self.export.lock().unwrap_or_else(PoisonError::into_inner) = match &result {
            Err(Error::Export(message)) => Some(message.clone()),
            Err(e) => Some(e.to_string()),
            Ok(()) => None,
        };
        result
    }
}

/// One bounded queue and a dedicated writer per handle. Share the handle
/// with `Arc`. Prefer `close` to observe any calls left uncommitted.
pub struct SqliteLedger {
    pub(super) path: PathBuf,
    pub(super) view: std::sync::RwLock<super::UsageView>,
    pub(super) cache: super::cache::Cache,
    queue: Option<SyncSender<Message>>,
    worker: Option<JoinHandle<()>>,
    health: Arc<Health>,
}

impl SqliteLedger {
    pub fn open(directory: &Path) -> Result<Self, Error> {
        let dir = std::path::absolute(directory)?;
        let db = database::open(&dir)?;
        // Surface contention promptly and keep the same batch for the next attempt.
        db.busy_timeout(BUSY_WAIT)?;
        let path = dir.join(database::FILE);
        let health = Health::for_database(&path);
        // The compatibility export has independent health and recovery.
        let _ = health.sync(&db, &dir);
        let (queue, inbox) = mpsc::sync_channel(CAPACITY);
        let state = Arc::clone(&health);
        let worker = thread::Builder::new()
            .name("usage-writer".into())
            .spawn(move || {
                write(db, &dir, inbox, &state);
            })?;
        Ok(Self {
            path,
            view: Default::default(),
            cache: Default::default(),
            queue: Some(queue),
            worker: Some(worker),
            health,
        })
    }

    /// One pinned reporting view of an existing ledger. No schema creation,
    /// writer, new queue or mutation of the active writer's prices.
    pub fn reporting(directory: &Path, view: super::UsageView) -> Self {
        let path = directory.join(database::FILE);
        Self {
            health: Health::for_database(&path),
            path,
            view: std::sync::RwLock::new(view),
            cache: Default::default(),
            queue: None,
            worker: None,
        }
    }

    pub(crate) fn write_guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.health.sql.enter()
    }

    pub fn database_path(&self) -> &Path {
        &self.path
    }

    fn stopped(&self) -> Error {
        self.health
            .failed
            .get()
            .cloned()
            .map_or(Error::Stopped, Error::Database)
    }

    /// Poll from diagnostics, never from the reply path. A transient failure
    /// keeps the writer and its pending batch alive.
    pub fn health(&self) -> Result<(), Error> {
        if self.health.failed.get().is_some()
            || self.worker.as_ref().is_none_or(JoinHandle::is_finished)
        {
            return Err(self.stopped());
        }
        self.health.pending()?;
        if let Some(message) = self
            .health
            .export
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            return Err(Error::Export(message));
        }
        Ok(())
    }

    pub fn try_append(&self, call: CompletedCall) -> Result<(), Error> {
        if self.health.failed.get().is_some() {
            return Err(self.stopped());
        }
        let queue = self.queue.as_ref().ok_or(Error::Stopped)?;
        // The worker can finish a commit before try_send returns. Count first
        // and undo rejected sends. The final count is read after join.
        self.health.outstanding.fetch_add(1, Ordering::Relaxed);
        queue.try_send(Message::Call(Box::new(call))).map_err(|e| {
            self.health.outstanding.fetch_sub(1, Ordering::Relaxed);
            match e {
                TrySendError::Full(_) => Error::Full,
                TrySendError::Disconnected(_) => self.stopped(),
            }
        })
    }

    // A full queue means the writer is already scheduled to sync. The
    // SQLite commit precedes the wakeup, so it cannot miss a new row.
    pub(crate) fn wake_export(&self, db: &Connection) {
        if let Some(queue) = &self.queue {
            let _ = queue.try_send(Message::Export);
        } else if let Some(dir) = self.path.parent() {
            // Reporting has no queue. Export after commit under the same
            // cross-process lock, with normal recovery on the next open.
            let _ = export::sync(db, dir, &self.health.sql);
        }
    }

    pub fn flush(&self) -> Result<(), Error> {
        let (send, done) = mpsc::channel();
        let queue = self.queue.as_ref().ok_or(Error::Stopped)?;
        let mut barrier = Message::Flush(send);
        let start = Instant::now();
        loop {
            match queue.try_send(barrier) {
                Ok(()) => break,
                Err(TrySendError::Disconnected(_)) => return Err(self.stopped()),
                Err(TrySendError::Full(msg)) => {
                    if start.elapsed() >= database::WAIT {
                        self.health.pending()?;
                        return Err(Error::Full);
                    }
                    barrier = msg;
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
        loop {
            match done.recv_timeout(database::WAIT) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(self.stopped()),
                Err(mpsc::RecvTimeoutError::Timeout) => self.health.pending()?,
            }
        }
    }
    /// Drain the writer. All batches share a five-second retry budget for
    /// transient errors. An export failure alone has an unwritten count of zero.
    pub fn close(self) -> Result<(), CloseError> {
        self.close_with_timeout(CLOSE_WAIT)
    }

    /// The timeout bounds retries, not a filesystem operation already in progress.
    pub fn close_with_timeout(mut self, timeout: Duration) -> Result<(), CloseError> {
        self.shutdown(timeout)
    }

    fn shutdown(&mut self, timeout: Duration) -> Result<(), CloseError> {
        let Some(worker) = self.worker.take() else {
            return Ok(());
        };
        let _ = self.health.closing.set((Instant::now(), timeout));
        self.queue.take();
        let panicked = worker.join().is_err();
        let unwritten = self.health.outstanding.load(Ordering::Relaxed);
        let cause = if panicked || unwritten != 0 || self.health.failed.get().is_some() {
            self.stopped()
        } else if let Some(message) = self
            .health
            .export
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            Error::Export(message)
        } else {
            return Ok(());
        };
        Err(CloseError { unwritten, cause })
    }
}

impl Drop for SqliteLedger {
    fn drop(&mut self) {
        let _ = self.shutdown(CLOSE_WAIT);
    }
}

fn write(mut db: Connection, dir: &Path, inbox: Receiver<Message>, health: &Health) {
    let mut batch = Vec::with_capacity(BATCH);
    let mut retry_export = health
        .export
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some();
    loop {
        let first = if retry_export {
            match inbox.recv_timeout(Duration::from_secs(1)) {
                Ok(first) => first,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    retry_export = health.sync(&db, dir).is_err();
                    continue;
                }
            }
        } else if let Ok(first) = inbox.recv() {
            first
        } else {
            break;
        };
        let mut barrier = None;
        for msg in std::iter::once(first).chain(inbox.try_iter()).take(BATCH) {
            match msg {
                Message::Call(call) => batch.push(call),
                Message::Export => (),
                Message::Flush(send) => {
                    barrier = Some(send);
                    break;
                }
            }
        }
        if !batch.is_empty() {
            if let Err(e) = health.commit(&mut db, &batch) {
                // Publish the failure before dropping any pending barriers.
                let _ = health.failed.set(e.to_string());
                return;
            }
            batch.clear();
        }
        let result = health.sync(&db, dir);
        retry_export = result.is_err();
        if let Some(send) = barrier {
            let _ = send.send(result);
        }
    }
    super::clean::finish(dir, db);
}

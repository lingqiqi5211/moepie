use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use rusqlite::Connection;

use super::{CompletedCall, Error, database, export};

const CAPACITY: usize = 4096;
const BATCH: usize = 512;

enum Message {
    Call(Box<CompletedCall>),
    Export,
    Flush(mpsc::Sender<Result<(), Error>>),
}

#[derive(Default)]
struct Health {
    failed: OnceLock<String>,
    retrying: Mutex<Option<String>>,
    closing: AtomicBool,
    export: Mutex<Option<String>>,
}

impl Health {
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

    fn commit(&self, db: &mut Connection, batch: &[Box<CompletedCall>]) -> Result<(), Error> {
        let mut pause = Duration::from_millis(20);
        loop {
            match database::insert(db, batch) {
                Ok(()) => {
                    *self.retrying.lock().unwrap_or_else(PoisonError::into_inner) = None;
                    return Ok(());
                }
                Err(Error::Retry(message)) if !self.closing.load(Ordering::Acquire) => {
                    *self.retrying.lock().unwrap_or_else(PoisonError::into_inner) = Some(message);
                    thread::sleep(pause);
                    pause = (pause * 2).min(Duration::from_millis(500));
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn sync(&self, db: &Connection, dir: &Path) -> Result<(), Error> {
        let result = export::sync(db, dir);
        *self.export.lock().unwrap_or_else(PoisonError::into_inner) = match &result {
            Err(Error::Export(message)) => Some(message.clone()),
            Err(e) => Some(e.to_string()),
            Ok(()) => None,
        };
        result
    }
}

/// One bounded queue and a dedicated writer per handle. Share the handle
/// with `Arc`. Drop drains accepted messages, but only `flush` reports errors.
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
        db.busy_timeout(Duration::from_millis(250))?;
        let health = Arc::new(Health::default());
        // The compatibility export has independent health and recovery.
        let _ = health.sync(&db, &dir);
        let path = dir.join(database::FILE);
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
        self.queue
            .as_ref()
            .ok_or(Error::Stopped)?
            .try_send(Message::Call(Box::new(call)))
            .map_err(|e| match e {
                TrySendError::Full(_) => Error::Full,
                TrySendError::Disconnected(_) => self.stopped(),
            })
    }

    // A full queue means the writer is already scheduled to sync. The
    // SQLite commit precedes the wakeup, so it cannot miss a new row.
    pub(super) fn wake_export(&self) {
        if let Some(queue) = &self.queue {
            let _ = queue.try_send(Message::Export);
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
}

impl Drop for SqliteLedger {
    fn drop(&mut self) {
        self.health.closing.store(true, Ordering::Release);
        self.queue.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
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

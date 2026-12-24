use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
};

use rusqlite::Connection;

use super::{CompletedCall, Error, database, export};

const CAPACITY: usize = 4096;
const BATCH: usize = 512;

enum Message {
    Call(Box<CompletedCall>),
    Flush(mpsc::Sender<Result<(), Error>>),
}

#[derive(Default)]
struct Health {
    failed: OnceLock<String>,
    export: Mutex<Option<String>>,
}

impl Health {
    fn sync(&self, db: &Connection, dir: &Path) -> Result<(), Error> {
        let result = export::sync(db, dir);
        *self.export.lock().unwrap_or_else(PoisonError::into_inner) =
            result.as_ref().err().map(ToString::to_string);
        result
    }
}

/// One bounded queue and a dedicated writer per handle. Share the handle
/// with `Arc`. Drop drains accepted messages, but only `flush` reports errors.
pub struct SqliteLedger {
    pub(super) path: PathBuf,
    pub(super) view: std::sync::RwLock<super::UsageView>,
    queue: Option<SyncSender<Message>>,
    worker: Option<JoinHandle<()>>,
    health: Arc<Health>,
}

impl SqliteLedger {
    pub fn open(directory: &Path) -> Result<Self, Error> {
        let dir = std::path::absolute(directory)?;
        let db = database::open(&dir)?;
        export::sync(&db, &dir)?;
        let path = dir.join(database::FILE);
        let (queue, inbox) = mpsc::sync_channel(CAPACITY);
        let health = Arc::new(Health::default());
        let state = Arc::clone(&health);
        let worker = thread::Builder::new()
            .name("usage-writer".into())
            .spawn(move || {
                write(db, &dir, inbox, &state);
            })?;
        Ok(Self {
            path,
            view: Default::default(),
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

    /// Poll from diagnostics, never from the reply path. A database error
    /// stops the worker. An export error is retried on each batch or flush.
    pub fn health(&self) -> Result<(), Error> {
        if self.health.failed.get().is_some()
            || self.worker.as_ref().is_none_or(JoinHandle::is_finished)
        {
            return Err(self.stopped());
        }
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

    pub fn flush(&self) -> Result<(), Error> {
        let (send, done) = mpsc::channel();
        self.queue
            .as_ref()
            .ok_or(Error::Stopped)?
            .send(Message::Flush(send))
            .map_err(|_| self.stopped())?;
        done.recv().map_err(|_| self.stopped())?
    }
}

impl Drop for SqliteLedger {
    fn drop(&mut self) {
        self.queue.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn write(mut db: Connection, dir: &Path, inbox: Receiver<Message>, health: &Health) {
    let mut batch = Vec::with_capacity(BATCH);
    while let Ok(first) = inbox.recv() {
        let mut barrier = None;
        for msg in std::iter::once(first).chain(inbox.try_iter()).take(BATCH) {
            match msg {
                Message::Call(call) => batch.push(call),
                Message::Flush(send) => {
                    barrier = Some(send);
                    break;
                }
            }
        }
        if !batch.is_empty() {
            if let Err(e) = database::insert(&mut db, &batch) {
                // Publish the failure before dropping any pending barriers.
                let _ = health.failed.set(e.to_string());
                return;
            }
            batch.clear();
        }
        let result = health.sync(&db, dir);
        if let Some(send) = barrier {
            let _ = send.send(result);
        }
    }
}

//! One task owns both snapshot creation and replacement. Its bounded queue
//! carries wakeups, never snapshots. State remains available during disk IO.
use super::{Deadline, RestTable, Served, Timestamp, timing::remaining};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::spawn_blocking,
    time::timeout,
};

const RETRY: Duration = Duration::from_secs(2);

enum Command {
    Changed,
    Shutdown(oneshot::Sender<io::Result<()>>),
}

struct Tables {
    rests: RestTable,
    served: Served,
    retry: Option<Timestamp>,
}
impl Tables {
    fn due(&self, now: Timestamp) -> Option<Timestamp> {
        let rests = self.rests.needs_save().then_some(self.retry.unwrap_or(now));
        rests.into_iter().chain(self.served.due()).min()
    }
}

type Shared = Arc<Mutex<Tables>>;
fn lock(state: &Shared) -> MutexGuard<'_, Tables> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Create once for the lifetime of the listener, after loading the two tables.
pub struct OutageStore {
    state: Shared,
    wake: mpsc::Sender<Command>,
}
impl OutageStore {
    /// Requires a Tokio runtime. `clock` supplies wall time even after a slow write.
    pub fn new(
        dir: &Path,
        rests: RestTable,
        served: Served,
        clock: impl Fn() -> Timestamp + Send + 'static,
    ) -> Self {
        let state = Arc::new(Mutex::new(Tables {
            rests,
            served,
            retry: None,
        }));
        let (wake, rx) = mpsc::channel(1);
        tokio::spawn(run(dir.to_owned(), state.clone(), rx, clock));
        Self { state, wake }
    }

    /// Keep this synchronous operation short. Never load files in the callback.
    pub fn with<R>(&self, f: impl FnOnce(&mut RestTable, &mut Served) -> R) -> R {
        let mut state = lock(&self.state);
        let Tables { rests, served, .. } = &mut *state;
        let before = (rests.needs_save(), served.due());
        let result = f(rests, served);
        if before != (rests.needs_save(), served.due()) {
            // A pending wake already covers every change made under this lock.
            let _ = self.wake.try_send(Command::Changed);
        }
        result
    }

    /// Pending work, excluding the snapshot currently being written.
    pub fn next_write(&self, now: Timestamp) -> Option<Timestamp> {
        lock(&self.state).due(now)
    }

    /// Stop accepting requests first. Wait for the active write, then force
    /// pending changes and retries regardless of their batching deadline.
    pub async fn shutdown(&self) -> io::Result<()> {
        let (tx, rx) = oneshot::channel();
        let stopped = || io::Error::other("outage writer stopped");
        self.wake
            .send(Command::Shutdown(tx))
            .await
            .map_err(|_| stopped())?;
        rx.await.map_err(|_| stopped())?
    }
}

async fn run(
    dir: PathBuf,
    state: Shared,
    mut rx: mpsc::Receiver<Command>,
    clock: impl Fn() -> Timestamp,
) {
    loop {
        let now = clock();
        let due = lock(&state).due(now);
        let command = match due {
            None => Some(rx.recv().await),
            Some(at) => match remaining(at, now) {
                Some(wait) => timeout(wait, rx.recv()).await.ok(),
                None => None,
            },
        };
        if matches!(command, Some(Some(Command::Changed))) {
            continue;
        }
        let now = clock();
        let force = command.is_some();
        let batch = {
            let mut s = lock(&state);
            let rests = if force || s.retry.is_none_or(|at| at <= now) {
                s.rests.take_unsaved(now)
            } else {
                None
            };
            let served = if force || s.served.due().is_some_and(|at| at <= now) {
                s.served.take_due(now)
            } else {
                None
            };
            (rests, served)
        };
        let target = dir.clone();
        let Ok((rests, served)) = spawn_blocking(move || {
            let a = batch.0.map(|file| file.write(&target)).transpose();
            let b = batch.1.map(|file| file.write(&target, now)).transpose();
            (a, b)
        })
        .await
        else {
            return;
        };
        if let Some(stop) = command {
            if let Some(Command::Shutdown(tx)) = stop {
                let _ = tx.send(rests.and(served).map(|_| ()));
            }
            return;
        }
        let now = clock();
        let mut s = lock(&state);
        match rests {
            Err(_) => {
                s.rests.dirty = true;
                s.retry = Some(now.after(RETRY));
            }
            Ok(Some(())) => s.retry = None,
            Ok(None) => (),
        }
        if served.is_err() {
            s.served.save_failed(now);
        }
    }
}

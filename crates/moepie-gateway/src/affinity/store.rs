//! A single writer owns the file. Requests only enqueue a wakeup. A flush
//! bypasses the two-second window and acknowledges the actual disk write.
use super::{Affinity, Answer, KEEP, Recent, RuleState, Table, recent};
use crate::session::SessionKey;
use moepie_core::fs_store::{self, Access};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::spawn_blocking,
    time::Instant,
};

const VERSION: u32 = 1;
const DELAY: Duration = Duration::from_secs(2);
/// A failed write is tried again without a new change, at doubling intervals.
const RETRY_MAX: Duration = Duration::from_secs(60);
#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    answers: Vec<(SessionKey, Answer)>,
    rules: Vec<(SessionKey, RuleState)>,
}
impl<T: Clone> Recent<T> {
    fn snapshot(&self) -> Vec<(SessionKey, T)> {
        self.order
            .values()
            .map(|k| (*k, self.entries[k].1.clone()))
            .collect()
    }
}
impl Saved {
    fn restore(self, now: i64) -> Table {
        let mut table = Table::default();
        for (key, mut answer) in self.answers {
            if !answer.key.is_empty() && recent(now, answer.at, KEEP) {
                answer.at = answer.at.min(now);
                answer.hour.at = answer.hour.at.min(now);
                table.answers.put(key, answer.at, answer);
            }
        }
        for (key, mut state) in self.rules {
            if recent(now, state.at, KEEP) {
                state.at = state.at.min(now);
                state.answered = state.answered.map(|at| at.min(now));
                state.hour.at = state.hour.at.min(now);
                table.rules.put(key, state.at, state);
            }
        }
        table
    }
}

fn load(path: &Path, now: i64) -> io::Result<Table> {
    let Some(bytes) = fs_store::read(path)? else {
        return Ok(Table::default());
    };
    if let Ok(saved) = serde_json::from_slice::<Saved>(&bytes)
        && saved.version == VERSION
    {
        return Ok(saved.restore(now));
    }
    // The cache has no authoritative backup. Keep the original bytes before
    // permitting any replacement. A read or backup failure disables writing.
    for i in 0..100 {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".bad-{now}-{i}"));
        let backup = Path::new(&name);
        if fs_store::read(backup)?.is_none() {
            fs_store::write_atomic(backup, &bytes, Access::Private)?;
            return Ok(Table::default());
        }
    }
    Err(io::Error::other("cannot preserve damaged session state"))
}

#[derive(Clone)]
pub(super) struct Writer(mpsc::Sender<Message>);
enum Message {
    Changed(Instant),
    Flush(oneshot::Sender<io::Result<()>>),
}
impl Writer {
    pub(super) fn notify(&self) {
        // A full slot already guarantees a snapshot at least this recent.
        let _ = self.0.try_send(Message::Changed(Instant::now() + DELAY));
    }
}
impl Affinity {
    /// Call once at gateway startup, independent of provider reloading.
    pub async fn open(path: PathBuf, now: i64) -> Self {
        let file = path.clone();
        let loaded = spawn_blocking(move || load(&file, now)).await;
        let (tx, rx) = mpsc::channel(1);
        let mut state = Self {
            writer: Some(Writer(tx)),
            ..Default::default()
        };
        if let Ok(Ok(table)) = loaded {
            state.table = Arc::new(Mutex::new(table));
            tokio::spawn(run(rx, path, state.table.clone()));
        }
        state
    }
    pub async fn flush(&self) -> io::Result<()> {
        let Some(writer) = &self.writer else {
            return Ok(());
        };
        let (send, wait) = oneshot::channel();
        let failure = || io::Error::other("session cache writer unavailable");
        writer
            .0
            .send(Message::Flush(send))
            .await
            .map_err(|_| failure())?;
        wait.await.map_err(|_| failure())?
    }
}

async fn run(mut rx: mpsc::Receiver<Message>, path: PathBuf, table: Arc<Mutex<Table>>) {
    let mut written = 0;
    let mut deadline = None;
    let mut retry = DELAY;
    loop {
        let next = match deadline {
            Some(at) => tokio::select! {
                biased;
                _=tokio::time::sleep_until(at)=>None,
                next=rx.recv()=>next,
            },
            None => rx.recv().await,
        };
        let reply = match next {
            Some(Message::Changed(at)) => {
                deadline.get_or_insert(at);
                continue;
            }
            Some(Message::Flush(reply)) => Some(reply),
            None if rx.is_closed() && deadline.is_none() => break,
            None => None,
        };
        deadline = None;
        let target = path.clone();
        let shared = table.clone();
        let result = spawn_blocking(move || save(&target, &shared, written))
            .await
            .map_err(io::Error::other)
            .and_then(|r| r);
        match result {
            Ok(rev) => {
                written = rev;
                retry = DELAY;
            }
            // Nobody is left to wait for once the gateway let go of the state.
            Err(_) if rx.is_closed() => (),
            Err(_) => {
                deadline = Some(Instant::now() + retry);
                retry = (retry * 2).min(RETRY_MAX);
            }
        }
        if let Some(reply) = reply {
            let _ = reply.send(result.map(|_| ()));
        }
    }
}
fn save(path: &Path, table: &Mutex<Table>, written: u64) -> io::Result<u64> {
    let (rev, snapshot) = {
        let t = table.lock().unwrap_or_else(|e| e.into_inner());
        if t.revision == written {
            return Ok(written);
        }
        (
            t.revision,
            Saved {
                version: VERSION,
                answers: t.answers.snapshot(),
                rules: t.rules.snapshot(),
            },
        )
    };
    let bytes = serde_json::to_vec(&snapshot).map_err(io::Error::other)?;
    fs_store::write_atomic(path, &bytes, Access::Private)?;
    Ok(rev)
}

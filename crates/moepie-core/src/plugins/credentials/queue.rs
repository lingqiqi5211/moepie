//! The admission deadline bounds waiting, never an already admitted disk write.
use super::*;
use std::{
    sync::{
        Mutex,
        atomic::{AtomicU8, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{Mutex as Queue, Notify, Semaphore, SemaphorePermit},
    time::{sleep, timeout_at},
};

const WAITING: u8 = 0;
const WRITING: u8 = 1;
const CANCELLED: u8 = 2;

#[derive(Default)]
pub(super) struct Attempt {
    phase: AtomicU8,
    cancelled: Notify,
}
impl Attempt {
    pub(super) fn cancel(&self) {
        if self
            .phase
            .compare_exchange(WAITING, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.cancelled.notify_one();
        }
    }

    fn claim(&self) -> Result<(), Status> {
        self.phase
            .compare_exchange(WAITING, WRITING, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| Status::Cancelled)
    }
}

type Line = Queue<()>;
// The service can have overlapping host generations and several different
// data roots. Entries live only as long as some task holds that line.
static LINES: Mutex<BTreeMap<PathBuf, Weak<Line>>> = Mutex::new(BTreeMap::new());
static SLOTS: Semaphore = Semaphore::const_new(rpc::MAX_CALLS);
static BYTES: Semaphore = Semaphore::const_new(64 << 20);

fn line(root: &Path) -> Arc<Line> {
    let mut queues = LINES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(active) = queues.get(root).and_then(Weak::upgrade) {
        return active;
    }
    queues.retain(|_, line| line.strong_count() > 0);
    let next = Arc::new(Line::new(()));
    queues.insert(root.to_owned(), Arc::downgrade(&next));
    next
}

// Per-session monotonic login/logout generations scoped to one Book/host.
#[derive(Default)]
pub(super) struct SeatGens(Mutex<BTreeMap<String, u64>>);

impl SeatGens {
    pub(super) fn get(&self, key: &str) -> u64 {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .copied()
            .unwrap_or(0)
    }

    pub(super) fn snapshot(&self) -> BTreeMap<String, u64> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(super) fn bump<'a>(&self, keys: impl IntoIterator<Item = &'a str>) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for key in keys {
            let entry = map.entry(key.to_owned()).or_insert(0);
            *entry = entry.saturating_add(1);
        }
    }
}

fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| d.as_millis().try_into().ok())
        .unwrap_or(u64::MAX)
}

impl Change {
    fn charge(&self) -> Result<u32, Status> {
        let mut n = self.key.len() + self.body.as_ref().map_or(0, String::len);
        for (key, prior) in &self.expected {
            n += key.len() + prior.as_ref().map_or(0, String::len) + 96;
        }
        for (key, marker) in &self.markers {
            n += key.len() + marker.len() + 96;
        }
        n.try_into().map_err(|_| Status::Busy)
    }
}

pub(super) struct Job {
    root: PathBuf,
    gens: Arc<SeatGens>,
    change: Box<Change>,
    kind: Kind,
    deadline: Instant,
    before: u64,
    permit: Permit,
    attempt: Arc<Attempt>,
    _slot: SemaphorePermit<'static>,
    _bytes: SemaphorePermit<'static>,
}

impl Job {
    pub(super) fn admit(
        root: &Path,
        gens: Arc<SeatGens>,
        save: Save,
        permit: Permit,
        attempt: Arc<Attempt>,
    ) -> Result<Self, Status> {
        let budget = save.before.saturating_sub(millis()).min(1000);
        if budget == 0 {
            return Err(Status::Busy);
        }
        let now = Instant::now();
        let deadline = permit.end.min(now + Duration::from_millis(budget));
        let charge = save.change.charge()?;
        Ok(Self {
            root: root.to_owned(),
            gens,
            change: save.change,
            kind: save.kind,
            permit,
            attempt,
            deadline,
            before: save.before,
            _slot: SLOTS.try_acquire().map_err(|_| Status::Busy)?,
            _bytes: BYTES.try_acquire_many(charge).map_err(|_| Status::Busy)?,
        })
    }

    fn waiting(&self) -> Result<(), Status> {
        if self.attempt.phase.load(Ordering::Acquire) == CANCELLED {
            return Err(Status::Cancelled);
        }
        if Instant::now() >= self.deadline || millis() >= self.before {
            return Err(Status::Busy);
        }
        Ok(())
    }

    fn claim(&self) -> Result<(), Status> {
        if let Some(expected_gen) = self.permit.seat_gen
            && self.gens.get(&self.change.key) != expected_gen
        {
            return Err(Status::Changed);
        }
        if let Some(guard) = &self.permit.guard {
            if rpc::login::ConfigRevision::read(&self.root).as_ref().ok() != Some(&guard.config) {
                return Err(Status::Changed);
            }
            if millis() >= guard.before {
                return Err(Status::Cancelled);
            }
        }
        if Instant::now() >= self.permit.end {
            return Err(Status::Cancelled);
        }
        self.attempt.claim()
    }

    // Neither an open nor a stat belongs on the pipe task. A contended
    // attempt returns immediately; only this future waits for the next turn.
    async fn acquire(&self) -> Result<disk::Guard, Status> {
        loop {
            self.waiting()?;
            let root = self.root.clone();
            let result = tokio::task::spawn_blocking(move || disk::try_lock(&root))
                .await
                .map_err(|_| Status::Failed)?;
            match result {
                Err(Status::Busy) => sleep(Duration::from_millis(5)).await,
                other => return other,
            }
        }
    }

    pub(super) async fn run(self) -> ResultOfSave {
        let queue = line(&self.root);
        progress(&self.root, Step::Queued);
        let acquire = async {
            let turn = queue.lock_owned().await;
            let lock = self.acquire().await?;
            self.waiting()?;
            Ok((turn, lock))
        };
        let (turn, lock) = tokio::select! {
            biased;
            _ = self.attempt.cancelled.notified() => return Err(Status::Cancelled),
            held = timeout_at(self.deadline, acquire) => held.map_err(|_| Status::Busy)??,
        };
        // Move the queue permit into the blocking task too. Dropping an RPC
        // future cannot release the next writer while a syscall is running.
        tokio::task::spawn_blocking(move || {
            let _turn = turn;
            progress(&self.root, Step::Locked);
            if crate::accounts::discovery_disabled(&self.root).unwrap_or(true) {
                return Err(Status::Changed);
            }
            let result = disk::commit(&lock, self.kind, &self.change, || self.claim());
            if matches!(self.kind, Kind::Login | Kind::Logout)
                && matches!(result, Ok(_) | Err(Status::Unknown))
            {
                self.gens
                    .bump(self.change.expected.keys().map(String::as_str));
            }
            drop(lock);
            result
        })
        .await
        .map_err(|_| Status::Unknown)?
    }
}

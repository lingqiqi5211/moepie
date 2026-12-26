//! FIFO admission and the hard allocation budget are distinct. A small request
//! bypasses the queue, never the allocation cap. Growth never waits while
//! holding memory. All charges follow the owner and unwind on cancellation.
use super::Error;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{sync::Notify, time::timeout};

pub const THRESHOLD: usize = 1 << 20;
const WAIT: Duration = Duration::from_secs(100);
const MAX_WAITERS: usize = 1024;

#[derive(Default)]
struct State {
    held: usize,
    allocated: usize,
    queue: VecDeque<Arc<Notify>>,
}
impl State {
    fn fits(&self, soft: usize, bytes: usize) -> bool {
        self.held == 0 || bytes <= soft.saturating_sub(self.held)
    }
    fn wake(&self) {
        if let Some(next) = self.queue.front() {
            next.notify_one();
        }
    }
}
pub struct Room {
    soft: usize,
    hard: usize,
    state: Mutex<State>,
}
impl Room {
    pub fn for_memory(memory: usize) -> Arc<Self> {
        let soft = (memory / 32).max(64 << 20);
        // Include wire bytes, output, and temporary space during growth. A
        // single body may exceed the scheduling target, never this ceiling.
        let hard = soft
            .max(super::LIMIT)
            .saturating_mul(3)
            .saturating_add(16 << 20);
        Self::new(soft, hard)
    }
    pub fn new(soft: usize, hard: usize) -> Arc<Self> {
        Arc::new(Self {
            soft,
            hard,
            state: Mutex::default(),
        })
    }
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn limits(&self) -> (usize, usize) {
        (self.soft, self.hard)
    }
    pub fn usage(&self) -> (usize, usize, usize) {
        let state = self.lock();
        (state.held, state.allocated, state.queue.len())
    }
    pub async fn take(self: &Arc<Self>, bytes: usize) -> Result<Lease, Error> {
        let mut lease = Lease {
            room: self.clone(),
            size: 0,
        };
        if bytes < THRESHOLD {
            return Ok(lease);
        }
        if bytes > self.hard {
            return Err(Error::Full);
        }
        let mut waiter = Waiter::join(self, bytes)?;
        timeout(WAIT, async {
            while !waiter.admit(bytes) {
                waiter.signal.notified().await;
            }
            lease.size = bytes;
        })
        .await
        .map_err(|_| Error::Full)?;
        Ok(lease)
    }
    pub(super) fn reserve(self: &Arc<Self>, bytes: usize) -> Result<Allocation, Error> {
        let mut state = self.lock();
        if bytes > self.hard - state.allocated {
            return Err(Error::Full);
        }
        state.allocated += bytes;
        Ok(Allocation {
            room: self.clone(),
            bytes,
        })
    }
}

// Each queue entry belongs to exactly one pending future. No detached task
// can outlive it. Notify retains a signal sent between checking and awaiting.
struct Waiter<'a> {
    room: &'a Room,
    signal: Arc<Notify>,
    queued: bool,
}
impl<'a> Waiter<'a> {
    fn join(room: &'a Room, bytes: usize) -> Result<Self, Error> {
        let mut state = room.lock();
        // Leave room for one small wire body, a streaming zstd decoder
        // (2 MiB context + 2 MiB history), and overlapping output buffers.
        let headroom = (room.hard / 2).clamp(THRESHOLD, 7 * THRESHOLD);
        let waiting = !state.queue.is_empty() || !state.fits(room.soft, bytes);
        if state.queue.len() >= MAX_WAITERS || (waiting && room.hard - state.allocated < headroom) {
            return Err(Error::Full);
        }
        let signal = Arc::new(Notify::new());
        state.queue.push_back(signal.clone());
        Ok(Self {
            room,
            signal,
            queued: true,
        })
    }
    fn admit(&mut self, n: usize) -> bool {
        let mut state = self.room.lock();
        if !state
            .queue
            .front()
            .is_some_and(|s| Arc::ptr_eq(s, &self.signal))
            || !state.fits(self.room.soft, n)
        {
            return false;
        }
        state.held += n;
        state.queue.pop_front();
        self.queued = false;
        state.wake();
        true
    }
}
impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        if self.queued {
            let mut state = self.room.lock();
            state.queue.retain(|s| !Arc::ptr_eq(s, &self.signal));
            state.wake();
        }
    }
}

pub struct Lease {
    room: Arc<Room>,
    size: usize,
}
impl Lease {
    // Only a completed upload or a released decoder can join the FIFO.
    // Inside a decoder, return false to ask the caller to drop it first.
    pub(super) fn grow(&mut self, size: usize) -> Result<bool, Error> {
        if size < THRESHOLD || size <= self.size {
            return Ok(true);
        }
        let mut state = self.room.lock();
        if self.size == 0 && (!state.queue.is_empty() || !state.fits(self.room.soft, size)) {
            return Ok(false);
        }
        let total = state
            .held
            .checked_add(size - self.size)
            .filter(|n| *n <= self.room.hard)
            .ok_or(Error::Full)?;
        state.held = total;
        self.size = size;
        Ok(true)
    }
    pub async fn account(&mut self, size: usize) -> Result<(), Error> {
        if !self.grow(size)? {
            *self = self.room.take(size).await?;
        }
        Ok(())
    }
    pub(super) fn release_workspace(&mut self, size: usize) {
        let keep = if size < THRESHOLD { 0 } else { size };
        let mut state = self.room.lock();
        state.held -= self.size - keep;
        self.size = keep;
        state.wake();
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.room.lock();
        state.held -= self.size;
        state.wake();
    }
}
pub(super) struct Allocation {
    room: Arc<Room>,
    bytes: usize,
}
impl Drop for Allocation {
    fn drop(&mut self) {
        self.room.lock().allocated -= self.bytes;
    }
}

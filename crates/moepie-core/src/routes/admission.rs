//! Per-identity concurrency and rolling RPM reservations.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::Notify,
    time::{Instant, timeout_at},
};

const WINDOW: Duration = Duration::from_secs(61);
const LONGEST: Duration = Duration::from_secs(120);

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/admission.rs"]
mod tests;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Limits {
    pub concurrency: usize,
    pub queue: usize,
    pub wait: Duration,
    pub rpm: usize,
}
pub struct Concurrency {
    pub provider: Option<i32>,
    pub plugin: i32,
    pub account: Option<i32>,
}

pub enum SearchScope {
    Provider,
    Group,
}

impl Limits {
    /// `Some(0)` explicitly disables an inherited limit on a lane.
    pub fn checked(
        concurrency: Concurrency,
        queue: i32,
        wait_secs: i32,
        rpm: i32,
    ) -> Result<Self, Refusal> {
        let Concurrency {
            provider,
            plugin,
            account,
        } = concurrency;
        if [provider, account]
            .into_iter()
            .flatten()
            .any(|n| !(0..=1000).contains(&n))
            || !(0..=10000).contains(&queue)
            || !(0..=3600).contains(&wait_secs)
            || !(0..=10000).contains(&rpm)
        {
            return Err(Refusal::Invalid);
        }
        Ok(Self {
            concurrency: account.or(provider).unwrap_or(plugin.max(0)) as usize,
            queue: queue as usize,
            wait: Duration::from_secs(wait_secs as u64),
            rpm: rpm as usize,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("invalid request limits")]
    Invalid,
    #[error("queue full")]
    Full,
    #[error("waited too long for a slot")]
    Timeout { waited: Duration },
    #[error("requests per minute limit exceeded")]
    Rpm {
        limit: usize,
        after: Duration,
        wait: Duration,
    },
}
impl Refusal {
    pub fn retry_after(self) -> u64 {
        match self {
            Self::Rpm { after, .. } => after
                .as_secs()
                .saturating_add(u64::from(after.subsec_nanos() != 0))
                .max(1),
            _ => 1,
        }
    }
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Lane {
    pub busy: usize,
    pub waiting: usize,
    pub limit: usize,
}

#[derive(Clone)]
pub struct Admission {
    now: fn() -> Instant,
    lanes: Arc<Mutex<Lanes>>,
}

#[derive(Default)]
struct Lanes {
    states: HashMap<String, State>,
    // At most one expiry per retired identity and last metered send. A
    // reconfigured lane is checked again under the same lock before removal.
    retired: BTreeSet<(Instant, String)>,
}

#[must_use = "hold until the response stream ends"]
pub struct Permit {
    pub queued: Duration,
    pub rpm_wait: Duration,
    slot: Slot,
    provider: String,
    paid: AtomicBool,
}

pub struct Alternative<'a> {
    pub provider: &'a str,
    pub who: &'a str,
    pub reserve: bool,
}

#[derive(Default)]
struct State {
    limits: Limits,
    busy: usize,
    sequence: u64,
    slots: Queue,
    minute: Queue,
    sent: VecDeque<Instant>,
}

type Queue = BTreeMap<u64, Arc<Notify>>;
fn wake(queue: &Queue) {
    if let Some((_, signal)) = queue.first_key_value() {
        signal.notify_one();
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Slot,
    Minute { retry: bool },
}

impl State {
    fn queue(&mut self, kind: Kind) -> &mut Queue {
        match kind {
            Kind::Slot => &mut self.slots,
            Kind::Minute { .. } => &mut self.minute,
        }
    }
    fn room(&self) -> bool {
        self.limits.concurrency == 0 || self.busy < self.limits.concurrency
    }
    // Hand slots over synchronously. A granted waiter no longer counts
    // against the queue bound, even if its task hasn't run yet.
    fn grant(&mut self) {
        while self.room() {
            let Some((_, signal)) = self.slots.pop_first() else {
                break;
            };
            self.busy += 1;
            signal.notify_one();
        }
    }
    fn release(&mut self) {
        self.busy -= 1;
        self.grant();
    }
    fn prune(&mut self, now: Instant) {
        while self
            .sent
            .front()
            .is_some_and(|&t| now.duration_since(t) >= WINDOW)
        {
            self.sent.pop_front();
        }
    }
    // The slot at position i reuses the time one full window after i-limit.
    // Compute it without storing speculative timestamps. Cancellation and
    // live limit changes then need no rescheduling of individual timers.
    fn due(&self, now: Instant, ahead: usize) -> Instant {
        let n = self.limits.rpm;
        if n == 0 {
            return now;
        }
        // If a limit was lowered, the excess old requests must age out
        // before the first new request. Only the newest n can set its time.
        let excess = self.sent.len().saturating_sub(n);
        let i = self.sent.len() - excess + ahead;
        if i < n {
            return now;
        }
        let base = self.sent.get(excess + i % n).copied().unwrap_or(now);
        base + WINDOW * u32::try_from(i / n).unwrap_or(u32::MAX)
    }
    fn idle(&self) -> bool {
        self.busy == 0
            && self.slots.is_empty()
            && self.minute.is_empty()
            && self.sent.is_empty()
            && self.limits == Limits::default()
    }
}

// A slot exists even on an unlimited lane. Lowering a live limit must
// count those requests, and cannot revoke permits already in use.
struct Slot {
    owner: Admission,
    who: String,
}
impl Drop for Slot {
    fn drop(&mut self) {
        let lanes = &mut self.owner.lock().states;
        if let Some(st) = lanes.get_mut(&self.who) {
            st.release();
            if st.idle() {
                lanes.remove(&self.who);
            }
        }
    }
}

struct Waiter<'a> {
    owner: &'a Admission,
    who: &'a str,
    kind: Kind,
    id: Option<u64>,
    signal: Arc<Notify>,
    start: Instant,
}
impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        let Some(id) = self.id else {
            return;
        };
        let lanes = &mut self.owner.lock().states;
        if let Some(st) = lanes.get_mut(self.who) {
            let q = st.queue(self.kind);
            let head = q.first_key_value().is_some_and(|(&k, _)| k == id);
            if q.remove(&id).is_none() && matches!(self.kind, Kind::Slot) {
                // Granted just before cancellation, still owned by this waiter.
                st.release();
            } else if head {
                wake(q);
            }
            if st.idle() {
                lanes.remove(self.who);
            }
        }
    }
}

enum Action {
    Granted(Duration),
    Wait(Option<Instant>),
}
impl Waiter<'_> {
    fn check(&mut self) -> Result<Action, Refusal> {
        let lanes = &mut self.owner.lock().states;
        let now = (self.owner.now)();
        let st = lanes.entry(self.who.into()).or_default();
        let limits = st.limits;
        let q = st.queue(self.kind);
        let first = q.first_key_value().map(|(&id, _)| id);
        let head = first == self.id;
        let waited = if self.id.is_none() {
            Duration::ZERO
        } else {
            now.duration_since(self.start)
        };
        let until = match self.kind {
            Kind::Slot => {
                if let Some(id) = self.id {
                    if !q.contains_key(&id) {
                        self.id = None;
                        return Ok(Action::Granted(waited));
                    }
                    if !limits.wait.is_zero() && waited >= limits.wait {
                        return Err(Refusal::Timeout { waited });
                    }
                } else if limits.queue > 0 && q.len() >= limits.queue {
                    return Err(Refusal::Full);
                } else if head && st.room() {
                    st.busy += 1;
                    return Ok(Action::Granted(waited));
                }
                (!limits.wait.is_zero()).then(|| self.start + limits.wait)
            }
            Kind::Minute { retry } => {
                let ahead = match self.id {
                    None => q.len(),
                    Some(_) if head => 0,
                    Some(id) => q.range(..id).count(),
                };
                st.prune(now);
                let due = st.due(now, ahead);
                let wait = if limits.wait.is_zero() {
                    LONGEST
                } else {
                    limits.wait.min(LONGEST)
                };
                // A ready place already accounts for every earlier reservation.
                // Poll order must not turn a simultaneous opening into a timeout.
                if due <= now {
                    if limits.rpm > 0 {
                        st.sent.push_back(now);
                    }
                    if let Some(id) = self.id.take() {
                        st.minute.remove(&id);
                    }
                    wake(&st.minute);
                    if st.idle() {
                        lanes.remove(self.who);
                    }
                    return Ok(Action::Granted(waited));
                }
                let deadline = self.start + wait;
                if !retry && (waited >= wait || self.id.is_none() && due > deadline) {
                    return Err(Refusal::Rpm {
                        limit: limits.rpm,
                        after: due.duration_since(now),
                        wait,
                    });
                }
                if head {
                    Some(if retry { due } else { due.min(deadline) })
                } else if retry {
                    None
                } else {
                    Some(deadline)
                }
            }
        };
        if self.id.is_none() {
            st.sequence += 1;
            let id = st.sequence;
            st.queue(self.kind).insert(id, self.signal.clone());
            self.id = Some(id);
        }
        Ok(Action::Wait(until))
    }
}

impl Admission {
    /// Supply the runtime's monotonic clock, in the same domain as sleep_until.
    pub fn new(now: fn() -> Instant) -> Self {
        Self {
            now,
            lanes: Default::default(),
        }
    }
    fn lock(&self) -> MutexGuard<'_, Lanes> {
        let mut lanes = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
        let now = (self.now)();
        while lanes.retired.first().is_some_and(|(at, _)| *at <= now) {
            let (_, key) = lanes.retired.pop_first().expect("expiry present");
            if let Some(st) = lanes.states.get_mut(&key) {
                st.prune(now);
                if st.idle() {
                    lanes.states.remove(&key);
                }
            }
        }
        lanes
    }
    /// Configure once per identity and on change, including while requests wait.
    pub fn configure(&self, who: &str, limits: Limits) {
        let mut lanes = self.lock();
        let st = lanes.states.entry(who.into()).or_default();
        if limits != st.limits {
            let old = std::mem::replace(&mut st.limits, limits);
            st.prune((self.now)());
            st.grant();
            if old.wait != limits.wait {
                for signal in st.slots.values() {
                    signal.notify_one();
                }
            }
            if old.rpm != limits.rpm || old.wait != limits.wait {
                for signal in st.minute.values() {
                    signal.notify_one();
                }
            }
        }
        if st.idle() {
            lanes.states.remove(who);
        } else if limits == Limits::default()
            && let Some(&last) = st.sent.back()
        {
            lanes.retired.insert((last + WINDOW, who.into()));
        }
    }
    pub fn lanes(&self) -> HashMap<String, Lane> {
        self.lock()
            .states
            .iter()
            .filter(|(_, s)| s.busy > 0 || !s.slots.is_empty())
            .map(|(k, s)| {
                (
                    k.clone(),
                    Lane {
                        busy: s.busy,
                        waiting: s.slots.len(),
                        limit: s.limits.concurrency,
                    },
                )
            })
            .collect()
    }
    pub fn rpm_used(&self, who: &str) -> usize {
        self.lock().states.get_mut(who).map_or(0, |st| {
            st.prune((self.now)());
            st.sent.len() + st.minute.len()
        })
    }
    pub fn ready(&self, who: &str) -> bool {
        self.lock().states.get_mut(who).is_none_or(|st| {
            st.prune((self.now)());
            st.room()
                && st.slots.is_empty()
                && st.minute.is_empty()
                && (st.limits.rpm == 0 || st.sent.len() < st.limits.rpm)
        })
    }
    pub fn alternative(
        &self,
        candidates: &[Alternative<'_>],
        index: usize,
        scope: SearchScope,
        gave: bool,
    ) -> Option<usize> {
        let c = candidates.get(index)?;
        if gave || self.ready(c.who) {
            return None;
        }
        (index + 1..candidates.len()).find(|&i| {
            let m = &candidates[i];
            m.who != c.who
                && (matches!(scope, SearchScope::Group) || m.provider == c.provider)
                && !m.reserve
                && self.ready(m.who)
        })
    }
    async fn wait(&self, who: &str, kind: Kind) -> Result<Duration, Refusal> {
        let mut waiter = Waiter {
            owner: self,
            who,
            kind,
            id: None,
            start: (self.now)(),
            signal: Arc::new(Notify::new()),
        };
        loop {
            match waiter.check()? {
                Action::Granted(d) => return Ok(d),
                Action::Wait(None) => waiter.signal.notified().await,
                Action::Wait(Some(t)) => {
                    let _ = timeout_at(t, waiter.signal.notified()).await;
                }
            }
        }
    }
    /// Acquire a lane, then pay for the first transport call.
    pub async fn acquire(&self, provider: &str, who: &str) -> Result<Permit, Refusal> {
        let queued = self.wait(who, Kind::Slot).await?;
        let slot = Slot {
            owner: self.clone(),
            who: who.into(),
        };
        let rpm_wait = self.meter(who).await?;
        Ok(Permit {
            queued,
            rpm_wait,
            slot,
            provider: provider.into(),
            paid: AtomicBool::new(true),
        })
    }
    /// Meter calls outside a planned attempt, including token counts.
    pub async fn meter(&self, who: &str) -> Result<Duration, Refusal> {
        self.wait(who, Kind::Minute { retry: false }).await
    }
}
impl Permit {
    /// Call for each actual transport request. The first matching one is prepaid.
    pub async fn charge(&self, provider: &str, who: &str) -> Result<Duration, Refusal> {
        if provider != self.provider && who != self.slot.who {
            return self.slot.owner.meter(who).await;
        }
        if self.paid.swap(false, Ordering::AcqRel) {
            return Ok(Duration::ZERO);
        }
        self.slot
            .owner
            .wait(&self.slot.who, Kind::Minute { retry: true })
            .await
    }
}

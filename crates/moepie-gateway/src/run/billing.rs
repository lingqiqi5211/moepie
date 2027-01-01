//! The blocking worker owns both the limiter and its borrowed tickets. Only
//! live leases can enqueue a completion. A dropped receiver releases its ticket.
use super::direct::{Direct, Writer};
use crate::{live::Generation, plan::Budget};
use moepie_core::{
    access::Identity,
    budget::{self, Account, Estimate, Limiter, Limits, Reservation, Scope},
    clock::{TimeZone, Timestamp},
    usage::{CompletedCall, Error, SqliteLedger, UsageView},
};
use std::{
    collections::{HashMap, VecDeque},
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};
use tokio::sync::{
    OwnedSemaphorePermit, Semaphore,
    mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    oneshot, watch,
};

use tokio::time::{Instant, sleep_until};

// Twenty of the usage writer's 250 ms busy intervals. Queueing and
// retries share one deadline, on both the key and provider paths.
const RESERVE_WAIT: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_millis(25);

pub(super) type Denial = Option<(u64, Timestamp)>;
type Budgets = HashMap<String, Budget>;
struct Take {
    id: u64,
    generation: Arc<Generation>,
    now: Timestamp,
    who: Option<Arc<Identity>>,
    provider: Option<(String, Limits)>,
    model: String,
    bytes: i64,
    reply: oneshot::Sender<Result<(), Denial>>,
}
enum Job {
    Reserve(Take),
    Read(
        Arc<Generation>,
        Vec<String>,
        Timestamp,
        oneshot::Sender<Budgets>,
        OwnedSemaphorePermit,
    ),
    End(
        u64,
        Option<u64>,
        Option<Box<CompletedCall>>,
        OwnedSemaphorePermit,
    ),
    Stop(Instant, oneshot::Sender<io::Result<()>>),
}
pub(crate) struct Billing {
    tx: UnboundedSender<Job>,
    writer: Arc<Writer>,
    next: AtomicU64,
    room: Arc<Semaphore>,
    closing: watch::Sender<bool>,
}
pub(super) enum Lease {
    Direct(Direct),
    Reserved(Ticket),
}
pub(super) struct Ticket {
    tx: UnboundedSender<Job>,
    id: u64,
    permit: Option<OwnedSemaphorePermit>,
}
impl Ticket {
    fn end(&mut self, other: Option<u64>, call: Option<CompletedCall>) {
        if let Some(slot) = self.permit.take() {
            let _ = self
                .tx
                .send(Job::End(self.id, other, call.map(Box::new), slot));
        }
    }
}
impl Lease {
    pub fn settle(self, call: CompletedCall, provider: Option<Self>) {
        let other = match provider {
            Some(Self::Reserved(ticket)) => Some(ticket),
            _ => None,
        };
        match self {
            Self::Reserved(mut t) => t.end(
                other.map(|mut p| {
                    p.permit.take();
                    p.id
                }),
                Some(call),
            ),
            Self::Direct(w) => {
                if let Some(mut p) = other {
                    p.end(None, Some(call));
                } else {
                    w.append(call);
                }
            }
        }
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        self.end(None, None)
    }
}

fn limits(
    p: &moepie_core::providers::ProviderSettings,
) -> Result<Limits, moepie_core::usage::Error> {
    match p
        .billing
        .get("budgets")
        .filter(|v| v.get().trim() != "null")
    {
        Some(v) => {
            #[derive(serde::Deserialize)]
            struct SpendCap {
                period: budget::Period,
                usd: f64,
            }
            let caps: Vec<SpendCap> = serde_json::from_str(v.get())
                .map_err(|_| moepie_core::usage::Error::Invalid("provider budget"))?;
            Limits::new(caps.into_iter().map(|cap| budget::Limit {
                period: cap.period,
                cost: cap.usd,
                ..Default::default()
            }))
        }
        None => Limits::new([]),
    }
}
fn readings(
    l: &Limiter<'_>,
    generation: &Generation,
    subscriptions: &[String],
    now: Timestamp,
    zone: &TimeZone,
) -> Budgets {
    let mut out = Budgets::new();
    for p in &generation.providers.providers {
        if !p.enabled || p.account_only || subscriptions.contains(&p.id) {
            continue;
        }
        // Readings are advisory. The authoritative reserve below still fails
        // closed for this provider, without taking other providers offline.
        let Ok(limits) = limits(p) else { continue };
        if limits.as_slice().is_empty() {
            continue;
        }
        let account = Account {
            scope: Scope::Provider,
            id: &p.id,
            limits: &limits,
        };
        let Ok(all) = l.status(account, now, zone) else {
            break;
        };
        if let Some(s) = all
            .iter()
            .filter(|s| s.held())
            .max_by_key(|s| s.window.reset)
        {
            let (limit, spent, flight, currency) = (s.limit.cost, s.cost, s.reserved_cost, "usd");
            out.insert(
                p.id.clone(),
                Budget {
                    period: format!("{:?}", s.limit.period).to_ascii_lowercase(),
                    limit,
                    spent,
                    flight,
                    currency: currency.into(),
                    unread: false,
                    renew_ms: Some(s.window.reset.as_millisecond()),
                },
            );
        }
    }
    out
}
fn reserve<'a>(
    l: &'a Limiter<'a>,
    t: &Take,
    zone: &TimeZone,
) -> Result<Reservation<'a>, budget::Denied> {
    let mut accounts = Vec::new();
    if let Some((id, policy)) = &t.provider {
        accounts.push(Account {
            scope: Scope::Provider,
            id,
            limits: policy,
        });
    } else if let Some(who) = &t.who {
        accounts.push(Account {
            scope: Scope::Key,
            id: &who.key_id,
            limits: &who.limits,
        });
        if let Some(i) = &who.issuer {
            accounts.push(Account {
                scope: Scope::Key,
                id: &i.key_id,
                limits: &i.limits,
            });
        }
    }
    let members = t
        .generation
        .groups
        .find(&t.model)
        .map_or(&[][..], |(_, m)| m);
    let names: Vec<_> = members.iter().map(|m| [m.model.as_str()]).collect();
    let targets: Vec<_> = members
        .iter()
        .zip(&names)
        .map(|(m, models)| budget::Target {
            provider: &m.provider,
            models,
        })
        .collect();
    let estimate = Estimate {
        body_bytes: t.bytes,
        model: &t.model,
        targets: &targets,
        ..Default::default()
    };
    l.reserve(Ok(&accounts), estimate, t.now, zone)
}

// FIFO bounded by Billing::room. End removes cancelled waiters and also
// releases any hold whose transaction raced cancellation.
#[derive(Default)]
struct Waiting {
    queue: VecDeque<Take>,
    retry: Option<Instant>,
}
impl Waiting {
    fn poll<'a>(
        &mut self,
        l: &'a Limiter<'a>,
        tickets: &mut Tickets<'a>,
        db: &SqliteLedger,
        zone: &TimeZone,
    ) {
        self.retry = None;
        let Some(t) = self.queue.pop_front() else {
            return;
        };
        if t.reply.is_closed() {
            return;
        }
        let result = view(db, &t.generation)
            .map_err(budget::Denied::from)
            .and_then(|()| reserve(l, &t, zone));
        let reply = match result {
            Ok(first) => {
                tickets.slots.insert(t.id, first);
                Ok(())
            }
            Err(budget::Denied::Exhausted { status, .. }) => Err(Some((
                status.retry_after(t.now) as u64,
                status.window.reset,
            ))),
            Err(budget::Denied::Unavailable(Error::Retry(_))) => {
                self.queue.push_front(t);
                self.retry = Some(Instant::now() + RETRY);
                return;
            }
            Err(_) => Err(None),
        };
        let _ = t.reply.send(reply);
    }
}
fn view(db: &SqliteLedger, g: &Generation) -> Result<(), Error> {
    db.set_view(UsageView {
        prices: g.prices.clone(),
        ..Default::default()
    })
}
// Completed calls retain a permit from the same bounded pool. Moving both
// reservations into the queue keeps their release and append atomic.
struct Settlement<'a> {
    first: Reservation<'a>,
    other: Option<Reservation<'a>>,
    call: Box<CompletedCall>,
    _permit: OwnedSemaphorePermit,
}
#[derive(Default)]
struct Tickets<'a> {
    slots: HashMap<u64, Reservation<'a>>,
    pending: VecDeque<Settlement<'a>>,
    retry: Option<Instant>,
}
impl Tickets<'_> {
    fn finish(
        &mut self,
        id: u64,
        second: Option<u64>,
        call: Option<Box<CompletedCall>>,
        permit: OwnedSemaphorePermit,
    ) {
        let other = second.and_then(|id| self.slots.remove(&id));
        if let (Some(first), Some(call)) = (self.slots.remove(&id), call) {
            self.pending.push_back(Settlement {
                first,
                other,
                call,
                _permit: permit,
            });
        }
    }
    // One transaction per turn so a slow disk cannot starve Stop or End.
    fn settle(&mut self) -> Result<(), Error> {
        let entry = self.pending.front_mut().expect("pending call");
        entry.first.settle(&entry.call, entry.other.as_mut())?;
        self.pending.pop_front();
        Ok(())
    }
    async fn drain(&mut self, until: Instant) -> usize {
        let mut missing = 0;
        while !self.pending.is_empty() && Instant::now() < until {
            match self.settle() {
                Ok(()) => (),
                Err(Error::Retry(_)) => sleep_until(until.min(Instant::now() + RETRY)).await,
                Err(_) => {
                    self.pending.pop_front();
                    missing += 1;
                }
            }
        }
        missing + self.pending.len()
    }
}
async fn work(
    db: Arc<SqliteLedger>,
    mut rx: UnboundedReceiver<Job>,
    ready: mpsc::Sender<()>,
    writer: Arc<Writer>,
) {
    let Ok(l) = Limiter::new(&db) else { return };
    let l = l.with_busy_timeout(RETRY);
    let zone = TimeZone::system();
    let mut tickets = Tickets::default();
    let _ = ready.send(());
    let mut waiting = Waiting::default();
    let (stop, until) = loop {
        let pending = !tickets.pending.is_empty();
        let at = if pending {
            tickets.retry
        } else {
            waiting.retry
        };
        let job = tokio::select! {
            job = rx.recv() => job,
            _ = async { if let Some(at) = at { sleep_until(at).await; } }, if pending || !waiting.queue.is_empty() => {
                if pending {
                    tickets.retry = tickets.settle().err().map(|_| Instant::now() + RETRY);
                } else {
                    waiting.poll(&l, &mut tickets, &db, &zone);
                }
                continue;
            }
        };
        let Some(job) = job else {
            break (None, Instant::now() + RESERVE_WAIT);
        };
        match job {
            Job::Read(g, subscriptions, now, tx, _slot) => {
                let _ = tx.send(if !pending && view(&db, &g).is_ok() {
                    readings(&l, &g, &subscriptions, now, &zone)
                } else {
                    Budgets::new()
                });
            }
            Job::Reserve(t) => waiting.queue.push_back(t),
            Job::End(id, other, call, slot) => {
                // End can arrive before the worker grants a hold. Prune
                // cancelled waiters even during a long settlement outage.
                waiting.queue.retain(|t| t.id != id);
                tickets.finish(id, other, call, slot);
            }
            Job::Stop(until, tx) => break (Some(tx), until),
        }
    };
    let mut missing = tickets.drain(until).await + writer.seal();
    let active = tickets.slots.len();
    drop(tickets);
    drop(l);
    // seal waited for all try_append borrows and prevents any new ones.
    let db = Arc::into_inner(db).expect("sealed usage ledger has a single owner");
    let result = db.close().map_err(|e| {
        missing += e.unwritten;
        io::Error::other(e)
    });
    if let Some(tx) = stop {
        let _ = tx.send(if missing != 0 || active != 0 {
            Err(io::Error::other(format!(
                "{missing} uncommitted usage calls, {active} active reservations"
            )))
        } else {
            result
        });
    }
}
impl Billing {
    pub fn open(root: &Path) -> io::Result<Self> {
        let db = Arc::new(SqliteLedger::open(root).map_err(io::Error::other)?);
        let writer = Writer::new(&db);
        let worker = writer.clone();
        let (tx, rx) = unbounded_channel();
        let runtime = tokio::runtime::Handle::current();
        let (ready, wait) = mpsc::channel();
        std::thread::Builder::new()
            .name("gateway-budget".into())
            .spawn(move || runtime.block_on(work(db, rx, ready, worker)))?;
        wait.recv()
            .map_err(|_| io::Error::other("cannot open budget limiter"))?;
        Ok(Self {
            tx,
            writer,
            next: AtomicU64::new(1),
            room: Arc::new(Semaphore::new(4096)),
            closing: watch::Sender::new(false),
        })
    }
    pub async fn read(
        &self,
        g: Arc<Generation>,
        subscriptions: Vec<String>,
        now: Timestamp,
    ) -> Option<Budgets> {
        let Ok(slot) = self.room.clone().try_acquire_owned() else {
            return Some(Budgets::new());
        };
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Job::Read(g, subscriptions, now, tx, slot))
            .ok()?;
        rx.await.ok()
    }
    pub(super) fn closing(&self) -> bool {
        *self.closing.borrow()
    }
    pub(super) fn unreserved(&self) -> Option<Lease> {
        self.writer.enter(true).map(Lease::Direct)
    }
    pub(super) async fn take(
        &self,
        run: &super::Request,
        provider: Option<String>,
        model: String,
        bytes: i64,
    ) -> Result<Lease, Denial> {
        let mut closing = self.closing.subscribe();
        if *closing.borrow() {
            return Err(None);
        }
        let provider = if let Some(id) = provider {
            let p = run.frame.generation.providers.get(&id).ok_or(None)?;
            let policy = if p.account_only || run.readings.accounts.contains_key(&id) {
                Limits::new([]).map_err(|_| None)?
            } else {
                limits(p).map_err(|_| {
                    moepie_core::termsafe::diagnostic(format_args!(
                        "gateway: invalid budget for provider {id:?}"
                    ));
                    None
                })?
            };
            Some((id, policy))
        } else {
            None
        };
        let direct = if let Some((_, policy)) = &provider {
            policy.as_slice().is_empty() && !matches!(run.key, Some(Lease::Reserved(_)))
        } else {
            run.g.identity.as_ref().is_none_or(|who| !who.limited())
        };
        if direct {
            return self
                .writer
                .enter(provider.is_none())
                .map(Lease::Direct)
                .ok_or(None);
        }
        let permit = self.room.clone().try_acquire_owned().map_err(|_| None)?;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (reply, rx) = oneshot::channel();
        let t = Take {
            id,
            generation: run.frame.generation.clone(),
            now: run.now(),
            who: run.g.identity.clone(),
            provider,
            model,
            bytes,
            reply,
        };
        self.tx.send(Job::Reserve(t)).map_err(|_| None)?;
        let lease = Lease::Reserved(Ticket {
            tx: self.tx.clone(),
            id,
            permit: Some(permit),
        });
        tokio::select! {
            biased;
            _ = closing.changed() => return Err(None),
            result = tokio::time::timeout(RESERVE_WAIT, rx) => result.map_err(|_| None)?.map_err(|_| None)??,
        }
        Ok(lease)
    }
    pub async fn shutdown(&self) -> io::Result<()> {
        // Services::shutdown allows 30 s including the direct drain (5 s).
        // Leave db.close its full 5 s retry window plus 3 s for joins/IO.
        let until = Instant::now() + Duration::from_secs(22);
        self.closing.send_replace(true);
        self.writer.drain().await;
        let (tx, rx) = oneshot::channel();
        let _ = self.tx.send(Job::Stop(until, tx));
        rx.await
            .map_err(|_| io::Error::other("usage worker stopped"))?
    }
}

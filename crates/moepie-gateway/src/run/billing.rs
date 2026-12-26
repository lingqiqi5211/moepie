//! The blocking worker owns both the limiter and its borrowed tickets. Only
//! live leases can enqueue a completion. A dropped receiver releases its ticket.
use crate::{live::Generation, plan::Budget};
use moepie_core::{
    access::Identity,
    budget::{self, Account, Estimate, Limiter, Limits, Reservation, Scope},
    clock::{TimeZone, Timestamp},
    usage::{CompletedCall, SqliteLedger, UsageView},
};
use std::{
    collections::HashMap,
    io,
    path::Path,
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};
use tokio::sync::{
    OwnedSemaphorePermit, Semaphore,
    mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    oneshot,
};

type Denial = Option<u64>;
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
    Stop(oneshot::Sender<io::Result<()>>),
}
#[derive(Clone)]
pub(super) struct Writer {
    db: Weak<SqliteLedger>,
    rejected: Arc<AtomicUsize>,
}
pub(crate) struct Billing {
    tx: UnboundedSender<Job>,
    writer: Writer,
    next: AtomicU64,
    room: Arc<Semaphore>,
}
pub(super) enum Lease {
    Direct(Writer),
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
                } else if !w.db.upgrade().is_some_and(|db| db.try_append(call).is_ok()) {
                    w.rejected.fetch_add(1, Ordering::Relaxed);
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
fn reserve<'a>(l: &'a Limiter<'a>, t: &Take, zone: &TimeZone) -> Result<Reservation<'a>, Denial> {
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
        .map_err(|e| match e {
            budget::Denied::Exhausted { status, .. } => Some(status.retry_after(t.now) as u64),
            _ => None,
        })
}
// One slot per admitted ticket, including a failed settlement until it commits.
// Moving the second ticket here keeps its hold in the same atomic transaction.
struct Entry<'a> {
    first: Reservation<'a>,
    pending: Option<(
        Box<CompletedCall>,
        Option<Reservation<'a>>,
        OwnedSemaphorePermit,
    )>,
}
impl Entry<'_> {
    fn retry(&mut self) -> bool {
        let Some((call, other, _slot)) = self.pending.as_mut() else {
            return false;
        };
        self.first.settle(call, other.as_mut()).is_ok()
    }
}
struct Tickets<'a> {
    slots: HashMap<u64, Entry<'a>>,
    pending: usize,
}
impl Tickets<'_> {
    fn finish(
        &mut self,
        id: u64,
        second: Option<u64>,
        call: Option<Box<CompletedCall>>,
        permit: OwnedSemaphorePermit,
    ) {
        let other = second
            .and_then(|id| self.slots.remove(&id))
            .map(|e| e.first);
        let Some(mut entry) = self.slots.remove(&id) else {
            return;
        };
        let Some(call) = call else { return };
        entry.pending = Some((call, other, permit));
        if !entry.retry() {
            self.pending += 1;
            self.slots.insert(id, entry);
        }
    }
    fn retry(&mut self, closing: bool) {
        let mut failed = false;
        self.slots.retain(|_, entry| {
            if entry.pending.is_none() || failed && !closing {
                return true;
            }
            if entry.retry() {
                self.pending -= 1;
                false
            } else {
                failed = true;
                true
            }
        });
    }
}
async fn work(
    db: Arc<SqliteLedger>,
    mut rx: UnboundedReceiver<Job>,
    ready: mpsc::Sender<()>,
    rejected: Arc<AtomicUsize>,
) {
    let Ok(l) = Limiter::new(&db) else { return };
    let l = l.with_busy_timeout(Duration::from_millis(25));
    let zone = TimeZone::system();
    let mut tickets = Tickets {
        slots: HashMap::new(),
        pending: 0,
    };
    let mut stop = None;
    let _ = ready.send(());
    let mut retry = None;
    loop {
        let job = if tickets.pending > 0 {
            let at = *retry
                .get_or_insert_with(|| tokio::time::Instant::now() + Duration::from_millis(250));
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(at) => {
                    tickets.retry(false);
                    retry = None;
                    continue;
                }
                job = rx.recv() => job,
            }
        } else {
            rx.recv().await
        };
        let Some(job) = job else { break };
        let healthy = tickets.pending == 0;
        let view = |g: &Generation| {
            db.set_view(UsageView {
                prices: g.prices.clone(),
                ..Default::default()
            })
            .is_ok()
        };
        match job {
            Job::Read(g, subscriptions, now, tx, _slot) => {
                let _ = tx.send(if healthy && view(&g) {
                    readings(&l, &g, &subscriptions, now, &zone)
                } else {
                    Budgets::new()
                });
            }
            Job::Reserve(t) => {
                let result = if healthy && view(&t.generation) {
                    reserve(&l, &t, &zone)
                } else {
                    Err(None)
                };
                let _ = t.reply.send(result.map(|ticket| {
                    tickets.slots.insert(
                        t.id,
                        Entry {
                            first: ticket,
                            pending: None,
                        },
                    );
                }));
            }
            Job::End(id, other, call, slot) => tickets.finish(id, other, call, slot),
            Job::Stop(tx) => {
                stop = Some(tx);
                break;
            }
        }
    }
    tickets.retry(true);
    let mut missing = tickets.pending + rejected.load(Ordering::Relaxed);
    let active = tickets.slots.len() - tickets.pending;
    drop(tickets);
    drop(l);
    let result = Arc::try_unwrap(db)
        .map_err(|_| io::Error::other("active usage writer"))
        .and_then(|db| {
            db.close().map_err(|e| {
                missing += e.unwritten;
                io::Error::other(e)
            })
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
        let rejected = Arc::new(AtomicUsize::new(0));
        let writer = Writer {
            db: Arc::downgrade(&db),
            rejected: rejected.clone(),
        };
        let (tx, rx) = unbounded_channel();
        let runtime = tokio::runtime::Handle::current();
        let (ready, wait) = mpsc::channel();
        std::thread::Builder::new()
            .name("gateway-budget".into())
            .spawn(move || runtime.block_on(work(db, rx, ready, rejected)))?;
        wait.recv()
            .map_err(|_| io::Error::other("cannot open budget limiter"))?;
        Ok(Self {
            tx,
            writer,
            next: AtomicU64::new(1),
            room: Arc::new(Semaphore::new(4096)),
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
    pub(super) fn unreserved(&self) -> Lease {
        Lease::Direct(self.writer.clone())
    }
    pub(super) async fn take(
        &self,
        run: &super::Request,
        provider: Option<String>,
        model: String,
        bytes: i64,
    ) -> Result<Lease, Denial> {
        let provider = if let Some(id) = provider {
            let p = run.frame.generation.providers.get(&id).ok_or(None)?;
            let policy = if p.account_only || run.readings.accounts.contains_key(&id) {
                Limits::new([]).map_err(|_| None)?
            } else {
                limits(p).map_err(|_| {
                    eprintln!("gateway: invalid budget for provider {id:?}");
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
            run.g.identity.as_ref().is_none_or(|who| {
                who.limits.as_slice().is_empty()
                    && who
                        .issuer
                        .as_ref()
                        .is_none_or(|i| i.limits.as_slice().is_empty())
            })
        };
        if direct {
            return Ok(self.unreserved());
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
        rx.await.map_err(|_| None)??;
        Ok(lease)
    }
    pub async fn shutdown(&self) -> io::Result<()> {
        let (tx, rx) = oneshot::channel();
        let _ = self.tx.send(Job::Stop(tx));
        rx.await
            .map_err(|_| io::Error::other("usage worker stopped"))?
    }
}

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
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};

type Denial = Option<u64>;
type Budgets = HashMap<String, Budget>;
struct Take {
    id: u64,
    generation: Arc<Generation>,
    now: Timestamp,
    who: Option<Arc<Identity>>,
    provider: Option<String>,
    model: String,
    bytes: i64,
    reply: oneshot::Sender<Result<(), Denial>>,
}
enum Job {
    Reserve(Take),
    Read(Arc<Generation>, Timestamp, oneshot::Sender<Option<Budgets>>),
    End(
        u64,
        Option<u64>,
        Option<Box<CompletedCall>>,
        OwnedSemaphorePermit,
    ),
    Stop(oneshot::Sender<bool>),
}
pub(crate) struct Billing {
    tx: mpsc::Sender<Job>,
    next: AtomicU64,
    room: Arc<Semaphore>,
}
pub(super) struct Lease {
    tx: mpsc::Sender<Job>,
    id: u64,
    permit: Option<OwnedSemaphorePermit>,
}
impl Lease {
    fn end(&mut self, other: Option<u64>, call: Option<CompletedCall>) {
        if let Some(slot) = self.permit.take() {
            let _ = self
                .tx
                .send(Job::End(self.id, other, call.map(Box::new), slot));
        }
    }
    pub fn settle(mut self, call: CompletedCall, mut provider: Option<Self>) {
        let second = provider.as_mut().map(|p| {
            p.permit.take();
            p.id
        });
        self.end(second, Some(call));
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.end(None, None)
    }
}

fn limits(
    p: &moepie_core::providers::ProviderSettings,
) -> Result<Limits, moepie_core::usage::Error> {
    match p.billing.get("budgets") {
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
    now: Timestamp,
    zone: &TimeZone,
) -> Option<Budgets> {
    let mut out = Budgets::new();
    for p in &generation.providers.providers {
        let limits = limits(p).ok()?;
        if limits.as_slice().is_empty() {
            continue;
        }
        let account = Account {
            scope: Scope::Provider,
            id: &p.id,
            limits: &limits,
        };
        let all = l.status(account, now, zone).ok()?;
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
    Some(out)
}
fn reserve<'a>(l: &'a Limiter<'a>, t: &Take, zone: &TimeZone) -> Result<Reservation<'a>, Denial> {
    let mut accounts = Vec::new();
    let policy;
    if let Some(id) = &t.provider {
        policy = limits(t.generation.providers.get(id).ok_or(None)?).map_err(|_| None)?;
        accounts.push(Account {
            scope: Scope::Provider,
            id,
            limits: &policy,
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
fn finish(
    tickets: &mut HashMap<u64, Reservation<'_>>,
    id: u64,
    second: Option<u64>,
    call: Option<Box<CompletedCall>>,
) -> bool {
    let Some(mut first) = tickets.remove(&id) else {
        return call.is_none();
    };
    let mut other = second.and_then(|id| tickets.remove(&id));
    let Some(call) = call else { return true };
    (0..3).any(|_| first.settle(&call, other.as_mut()).is_ok())
}
fn work(db: SqliteLedger, rx: mpsc::Receiver<Job>, ready: mpsc::Sender<()>) {
    let Ok(l) = Limiter::new(&db) else { return };
    let zone = TimeZone::system();
    let mut tickets = HashMap::new();
    let mut healthy = true;
    let mut stop = None;
    let _ = ready.send(());
    for job in rx {
        let view = |g: &Generation| {
            db.set_view(UsageView {
                prices: g.prices.clone(),
                ..Default::default()
            })
            .is_ok()
        };
        match job {
            Job::Read(g, now, tx) => {
                let _ = tx.send(if healthy && view(&g) {
                    readings(&l, &g, now, &zone)
                } else {
                    None
                });
            }
            Job::Reserve(t) => {
                let result = if healthy && view(&t.generation) {
                    reserve(&l, &t, &zone)
                } else {
                    Err(None)
                };
                let _ = t.reply.send(result.map(|ticket| {
                    tickets.insert(t.id, ticket);
                }));
            }
            Job::End(id, other, call, _slot) => healthy &= finish(&mut tickets, id, other, call),
            Job::Stop(tx) => {
                stop = Some(tx);
                break;
            }
        }
    }
    healthy &= tickets.is_empty();
    drop(tickets);
    drop(l);
    healthy &= db.close().is_ok();
    if let Some(tx) = stop {
        let _ = tx.send(healthy);
    }
}
impl Billing {
    pub fn open(root: &Path) -> io::Result<Self> {
        let db = SqliteLedger::open(root).map_err(io::Error::other)?;
        let (tx, rx) = mpsc::channel();
        let (ready, wait) = mpsc::channel();
        std::thread::Builder::new()
            .name("gateway-budget".into())
            .spawn(move || work(db, rx, ready))?;
        wait.recv()
            .map_err(|_| io::Error::other("cannot open budget limiter"))?;
        Ok(Self {
            tx,
            next: AtomicU64::new(1),
            room: Arc::new(Semaphore::new(4096)),
        })
    }
    pub async fn read(&self, g: Arc<Generation>, now: Timestamp) -> Option<Budgets> {
        let _slot = self.room.try_acquire().ok()?;
        let (tx, rx) = oneshot::channel();
        self.tx.send(Job::Read(g, now, tx)).ok()?;
        rx.await.ok()?
    }
    pub(super) async fn take(
        &self,
        run: &super::Request,
        provider: Option<String>,
        model: String,
        bytes: i64,
    ) -> Result<Lease, Denial> {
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
        let lease = Lease {
            tx: self.tx.clone(),
            id,
            permit: Some(permit),
        };
        rx.await.map_err(|_| None)??;
        Ok(lease)
    }
    pub async fn shutdown(&self) -> io::Result<()> {
        let (tx, rx) = oneshot::channel();
        let _ = self.tx.send(Job::Stop(tx));
        if rx.await == Ok(true) {
            Ok(())
        } else {
            Err(io::Error::other("unfinished usage settlement"))
        }
    }
}

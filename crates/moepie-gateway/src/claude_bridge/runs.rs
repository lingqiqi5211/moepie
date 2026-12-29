use moepie_core::accounts::AccountKey;
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{broadcast, watch},
    time::{Instant, sleep_until, timeout_at},
};

const ROOM_WAIT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    Disconnected,
    Handover,
    Expired,
    Shutdown,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Admission {
    Full,
    Closed,
}

pub(super) struct Runs {
    shared: Arc<Mutex<Table>>,
    changes: watch::Sender<()>,
    default_limit: Option<usize>,
}

#[derive(Default)]
struct Table {
    entries: HashMap<u64, Entry>,
    next: u64,
    closed: bool,
}

struct Entry {
    account: AccountKey,
    home: watch::Receiver<Option<bool>>,
    stop: watch::Sender<Option<Stop>>,
    done: watch::Receiver<()>,
}

/// The worker owns the process and its resources. It must not return before
/// it has stopped/reaped the child and finished the account lease.
pub(super) struct Cancel {
    stop: watch::Receiver<Option<Stop>>,
    home: watch::Sender<Option<bool>>,
    ticket: TicketSource,
}

struct TicketSource {
    stop: watch::Sender<Option<Stop>>,
    done: watch::Receiver<()>,
}

/// Keep this with the client body, or transfer it to a scoped parked run.
pub(super) struct Ticket {
    source: TicketSource,
    armed: bool,
}

impl TicketSource {
    fn ticket(&self) -> Ticket {
        Ticket {
            source: Self {
                stop: self.stop.clone(),
                done: self.done.clone(),
            },
            armed: true,
        }
    }
}

pub(super) struct Registration {
    shared: Arc<Mutex<Table>>,
    id: u64,
    changes: watch::Sender<()>,
    _done: watch::Sender<()>,
}

fn stop(tx: &watch::Sender<Option<Stop>>, why: Stop) {
    tx.send_if_modified(|reason| {
        if reason.is_some() {
            return false;
        }
        *reason = Some(why);
        true
    });
}

impl Runs {
    pub(super) fn new(default_limit: Option<usize>) -> Self {
        Self {
            shared: Default::default(),
            changes: watch::channel(()).0,
            default_limit,
        }
    }

    pub(super) async fn admit(
        &self,
        account: &AccountKey,
        override_limit: i64,
        deadline: Instant,
    ) -> Result<(Registration, Cancel), Admission> {
        let deadline = deadline.min(Instant::now() + ROOM_WAIT);
        let mut changes = self.changes.subscribe();
        loop {
            if Instant::now() >= deadline {
                return Err(Admission::Full);
            }
            match self.register(account, override_limit) {
                Err(Admission::Full) => timeout_at(deadline, changes.changed())
                    .await
                    .map_err(|_| Admission::Full)?
                    .map_err(|_| Admission::Closed)?,
                result => return result,
            }
        }
    }

    fn register(
        &self,
        account: &AccountKey,
        override_limit: i64,
    ) -> Result<(Registration, Cancel), Admission> {
        let mut table = self.shared.lock().unwrap();
        if table.closed {
            return Err(Admission::Closed);
        }
        let limit = (override_limit > 0)
            .then(|| usize::try_from(override_limit).unwrap_or(usize::MAX))
            .or(self.default_limit);
        if limit.is_some_and(|limit| table.entries.len() >= limit) {
            return Err(Admission::Full);
        }
        let (stop_tx, stop_rx) = watch::channel(None);
        let (done_tx, done_rx) = watch::channel(());
        let (home_tx, home_rx) = watch::channel(None);
        let id = table.next;
        table.next = id.checked_add(1).expect("Claude run index exhausted");
        table.entries.insert(
            id,
            Entry {
                account: account.clone(),
                home: home_rx,
                stop: stop_tx.clone(),
                done: done_rx.clone(),
            },
        );
        drop(table);
        Ok((
            Registration {
                shared: self.shared.clone(),
                id,
                changes: self.changes.clone(),
                _done: done_tx,
            },
            Cancel {
                stop: stop_rx,
                home: home_tx,
                ticket: TicketSource {
                    stop: stop_tx,
                    done: done_rx,
                },
            },
        ))
    }

    /// D1 holds both gates while it drains the destination and the home.
    /// An unclassified start may already hold either marker. Lagged listeners
    /// don't know the destination and must interrupt all existing runs.
    fn handover(&self, destination: Option<&AccountKey>) {
        let table = self.shared.lock().unwrap();
        for entry in table.entries.values() {
            if destination.is_none_or(|key| key == &entry.account)
                || *entry.home.borrow() != Some(false)
            {
                stop(&entry.stop, Stop::Handover);
            }
        }
    }

    pub(super) async fn watch(
        &self,
        mut changes: broadcast::Receiver<AccountKey>,
        reset: impl Fn(),
    ) {
        loop {
            match changes.recv().await {
                Ok(destination) => self.handover(Some(&destination)),
                Err(broadcast::error::RecvError::Lagged(_)) => self.handover(None),
                Err(broadcast::error::RecvError::Closed) => return,
            }
            reset();
        }
    }

    pub(super) async fn shutdown(&self) {
        let entries = {
            let mut table = self.shared.lock().unwrap();
            table.closed = true;
            table
                .entries
                .values()
                .map(|entry| {
                    stop(&entry.stop, Stop::Shutdown);
                    entry.done.clone()
                })
                .collect::<Vec<_>>()
        };
        self.changes.send_replace(());
        for mut done in entries {
            let _ = done.changed().await;
        }
    }
}

impl Registration {
    pub(super) fn spawn<F: Future<Output = ()> + Send + 'static>(
        self,
        cancel: Cancel,
        expires: Instant,
        work: impl FnOnce(Cancel) -> F + Send + 'static,
    ) -> Ticket {
        let initial = cancel.ticket();
        let signal = cancel.ticket.stop.clone();
        tokio::spawn(async move {
            {
                // Build the process future on the worker. Keeping it inline in
                // the spawned task can overflow a 1 MiB Windows caller stack.
                let mut work = Box::pin(work(cancel));
                let expiry = async {
                    if expires > Instant::now() {
                        sleep_until(expires).await;
                    }
                };
                tokio::select! {
                    biased;
                    () = expiry => {
                        stop(&signal, Stop::Expired);
                        work.await;
                    }
                    () = &mut work => {},
                }
            }
            drop(self);
        });
        initial
    }
}

impl Cancel {
    /// Call immediately after prepare_run; until then handover includes us.
    pub(super) fn located(&self, home: bool) {
        self.home.send_replace(Some(home));
    }

    pub(super) fn reason(&self) -> Option<Stop> {
        *self.stop.borrow()
    }

    pub(super) fn ticket(&self) -> Ticket {
        self.ticket.ticket()
    }

    /// Hold the cancellation state while publishing one synchronous sample.
    pub(super) fn while_live<T>(&self, publish: impl FnOnce() -> T) -> Option<T> {
        let reason = self.stop.borrow();
        reason.is_none().then(publish)
    }

    pub(super) async fn wait(&self) -> Stop {
        self.stop
            .clone()
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|reason| *reason)
            .unwrap_or(Stop::Shutdown)
    }
}

impl Ticket {
    pub(super) fn while_live(&self, deliver: impl FnOnce()) {
        let reason = self.source.stop.borrow();
        if reason.is_none() {
            deliver();
        }
    }

    pub(super) async fn finished(&mut self) {
        let _ = self.source.done.changed().await;
    }

    /// The client received a complete tool-call reply. Its continuation now
    /// has its own ticket, and the worker keeps the borrowed account alive.
    pub(super) fn park(mut self) {
        self.armed = false;
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if self.armed {
            stop(&self.source.stop, Stop::Disconnected);
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.shared.lock().unwrap().entries.remove(&self.id);
        self.changes.send_replace(());
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_runs.rs"]
mod tests;

use moepie_core::accounts::AccountKey;
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex},
};
use tokio::{
    sync::{broadcast, watch},
    time::{Instant, sleep_until},
};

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
    limit: usize,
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
}

/// Keep this with the client body, or transfer it to a scoped parked run.
pub(super) struct Ticket {
    stop: watch::Sender<Option<Stop>>,
    done: watch::Receiver<()>,
}

struct Registration {
    shared: Arc<Mutex<Table>>,
    id: u64,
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
    pub(super) fn new(limit: usize) -> Self {
        Self {
            shared: Default::default(),
            limit,
        }
    }

    pub(super) fn start<F: Future<Output = ()> + Send + 'static>(
        &self,
        account: AccountKey,
        expires: Instant,
        work: impl FnOnce(Cancel) -> F + Send + 'static,
    ) -> Result<Ticket, Admission> {
        let mut table = self.shared.lock().unwrap();
        if table.closed {
            return Err(Admission::Closed);
        }
        if table.entries.len() >= self.limit {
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
                account,
                home: home_rx,
                stop: stop_tx.clone(),
                done: done_rx.clone(),
            },
        );
        drop(table);
        let signal = stop_tx.clone();
        let registered = Registration {
            shared: self.shared.clone(),
            id,
            _done: done_tx,
        };
        tokio::spawn(async move {
            {
                let work = work(Cancel {
                    stop: stop_rx,
                    home: home_tx,
                });
                tokio::pin!(work);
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
            drop(registered);
        });
        Ok(Ticket {
            stop: stop_tx,
            done: done_rx,
        })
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

    pub(super) async fn watch(&self, mut changes: broadcast::Receiver<AccountKey>) {
        loop {
            match changes.recv().await {
                Ok(destination) => self.handover(Some(&destination)),
                Err(broadcast::error::RecvError::Lagged(_)) => self.handover(None),
                Err(broadcast::error::RecvError::Closed) => return,
            }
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
        for mut done in entries {
            let _ = done.changed().await;
        }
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
    pub(super) async fn finished(&mut self) {
        let _ = self.done.changed().await;
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        stop(&self.stop, Stop::Disconnected);
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.shared.lock().unwrap().entries.remove(&self.id);
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_runs.rs"]
mod tests;

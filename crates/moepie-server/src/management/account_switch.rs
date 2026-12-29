//! Explicit local switch entry for the management host to own and authorize.
use crate::{
    live::Runtime,
    signin::{
        Operation,
        antigravity::{self, AppliedSwitch},
    },
};
use moepie_core::{
    accounts::{
        self, AccountKey,
        antigravity::{Desktop, GuardStatus, Location, LoginChange, SwitchNotice, timeline},
    },
    logins::Error,
};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    sync::{Mutex, watch},
    task::JoinHandle,
    time::{Instant, sleep},
};

const POLL: Duration = Duration::from_secs(30);
const DENIED_BACKOFF: Duration = Duration::from_secs(10 * 60);

/// A process in the local session that can still write to the same agy store.
#[derive(Clone, Eq, Hash, PartialEq)]
pub struct Process {
    pub pid: u32,
    /// Start identity from the OS. A reused PID is a different process.
    pub started: String,
}

pub struct Processes {
    pub desktop: Desktop,
    pub writers: HashSet<Process>,
}

/// The local host supplies process observations for the selected agy store.
/// Missing observations are an error. An empty set confirms no live writers.
pub trait ProcessProbe: Send + Sync {
    fn observe(&self) -> Operation<'_, Processes>;
}

pub struct Receipt {
    pub notice: SwitchNotice,
    /// Failure to record the confirmed login does not undo the switch.
    pub timeline_error: Option<accounts::Error>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Idle,
    Watching,
    BackingOff(Error),
    Failed(Error),
    TimelineFailed(accounts::Error),
}

pub struct SwitchHost(Arc<Host>);

struct Host {
    runtime: Arc<Runtime>,
    location: Store,
    probe: Arc<dyn ProcessProbe>,
    status: watch::Sender<Status>,
    state: Mutex<State>,
}

enum Store {
    System(PathBuf),
    Selected(Location),
}

#[derive(Default)]
struct State {
    closed: bool,
    guard: Option<Guard>,
}

struct Guard {
    applied: AppliedSwitch,
    writers: HashSet<Process>,
    task: JoinHandle<()>,
}

impl State {
    fn stop(&mut self) {
        if let Some(guard) = self.guard.take() {
            guard.task.abort();
        }
    }
}

impl SwitchHost {
    /// Hold one host per local credential store for the management lifetime.
    pub fn system(runtime: Arc<Runtime>, home: PathBuf, probe: Arc<dyn ProcessProbe>) -> Self {
        Self::new(runtime, Store::System(home), probe)
    }

    /// Select an isolated slot backend explicitly.
    #[doc(hidden)]
    pub fn selected(
        runtime: Arc<Runtime>,
        location: Location,
        probe: Arc<dyn ProcessProbe>,
    ) -> Self {
        Self::new(runtime, Store::Selected(location), probe)
    }

    fn new(runtime: Arc<Runtime>, location: Store, probe: Arc<dyn ProcessProbe>) -> Self {
        Self(Arc::new(Host {
            runtime,
            location,
            probe,
            status: watch::channel(Status::Idle).0,
            state: Mutex::new(State::default()),
        }))
    }

    pub fn status(&self) -> watch::Receiver<Status> {
        self.0.status.subscribe()
    }

    /// The caller checks local authorization before requesting the switch.
    /// Once accepted, complete the checked write even if the caller disconnects.
    pub async fn switch(&self, key: AccountKey) -> Result<Receipt, Error> {
        let host = self.0.clone();
        tokio::spawn(async move { host.switch(key).await })
            .await
            .map_err(|_| Error::Unavailable)?
    }

    pub async fn shutdown(&self) {
        let mut state = self.0.state.lock().await;
        state.closed = true;
        state.stop();
        self.0.status.send_replace(Status::Idle);
    }
}

impl Host {
    async fn switch(self: Arc<Self>, key: AccountKey) -> Result<Receipt, Error> {
        let mut state = self.state.lock().await;
        if state.closed {
            return Err(Error::Unavailable);
        }
        let Processes { desktop, writers } = self.probe.observe().await?;
        if state
            .guard
            .as_ref()
            .is_some_and(|guard| guard.writers.is_disjoint(&writers))
        {
            state.stop();
            self.status.send_replace(Status::Idle);
        }
        let switched = if let Some(guard) = &state.guard {
            guard.applied.switch_next(key, desktop).await
        } else {
            match &self.location {
                Store::System(home) => {
                    antigravity::switch_system(self.runtime.clone(), key, home, desktop).await
                }
                Store::Selected(location) => {
                    antigravity::switch(self.runtime.clone(), key, location.clone(), desktop).await
                }
            }
        };
        let (applied, notice) = match switched {
            Ok(result) => result,
            Err(error) => {
                if error == Error::Recovery {
                    state.stop();
                    self.status.send_replace(Status::Failed(error));
                }
                return Err(error);
            }
        };
        let timeline_error = self.record(applied.confirmed_login_change()).await.err();
        state.stop();
        if !writers.is_empty() && applied.has_displaced_logins() {
            let task = tokio::spawn(poll(Arc::downgrade(&self)));
            state.guard = Some(Guard {
                applied,
                writers,
                task,
            });
            self.status.send_replace(Status::Watching);
        } else {
            self.status.send_replace(Status::Idle);
        }
        Ok(Receipt {
            notice,
            timeline_error,
        })
    }

    async fn record(&self, change: Option<LoginChange>) -> Result<(), accounts::Error> {
        let Some(LoginChange { prev, user }) = change else {
            return Ok(());
        };
        let at = self.runtime.clock.now();
        let root = self.runtime.root.clone();
        tokio::task::spawn_blocking(move || {
            timeline::record(&root, timeline::Event { at, user, prev })
        })
        .await
        .map_err(|_| accounts::Error::Write)?
    }
}

async fn poll(host: Weak<Host>) {
    let mut retry_at = Instant::now();
    loop {
        sleep(POLL).await;
        let Some(host) = host.upgrade() else {
            return;
        };
        let mut state = host.state.lock().await;
        let Some(guard) = &mut state.guard else {
            return;
        };
        let processes = host.probe.observe().await;
        let status = match processes {
            Err(error) => Status::Failed(error),
            Ok(live) if live.writers.is_disjoint(&guard.writers) => Status::Idle,
            Ok(_) if Instant::now() < retry_at => continue,
            Ok(_) => match guard.applied.recheck_observed().await {
                Ok(GuardStatus::Watching) => {
                    host.status.send_replace(Status::Watching);
                    continue;
                }
                Ok(GuardStatus::Stopped(change)) => host
                    .record(change)
                    .await
                    .err()
                    .map_or(Status::Idle, Status::TimelineFailed),
                Err(error @ (Error::Refused | Error::Timeout)) => {
                    retry_at = Instant::now() + DENIED_BACKOFF;
                    host.status.send_replace(Status::BackingOff(error));
                    continue;
                }
                Err(error) => Status::Failed(error),
            },
        };
        state.guard = None;
        host.status.send_replace(status);
        return;
    }
}

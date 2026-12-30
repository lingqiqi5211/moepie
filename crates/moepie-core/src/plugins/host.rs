use super::{
    loads::Loads,
    pipes::Session,
    startup::{self, Running},
    *,
};
use std::sync::{
    Arc, RwLock,
    atomic::{AtomicBool, Ordering},
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::{Instant, timeout_at},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Failure {
    #[error("plugin host could not start")]
    Start,
    #[error("plugin host exited")]
    Exit,
    #[error("invalid host reply")]
    Protocol,
    #[error("plugin host timed out")]
    Timeout,
    #[error("plugin host refused the call")]
    Rejected,
    #[error("reload plugins to resume after repeated failures")]
    Suspended,
    #[error("plugin host stopped")]
    Stopped,
    #[error("could not reap plugin host")]
    Sweep,
    #[error("plugin host busy")]
    Busy,
}

#[derive(Clone, Copy)]
pub struct Limits {
    pub init: Duration,
    pub plugin: Duration,
    pub probe: Duration,
    pub options: Duration,
    pub stop: Duration,
    pub renewal: Duration,
    pub stable: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            init: INIT_TIMEOUT,
            plugin: PLUGIN_TIMEOUT,
            probe: PROBE_TIMEOUT,
            options: OPTIONS_TIMEOUT,
            stop: SHUTDOWN_TIMEOUT,
            renewal: RENEWAL_TIMEOUT,
            stable: Duration::from_secs(600),
        }
    }
}

#[derive(Clone)]
pub struct Launch {
    /// Selected by Rust at launch. The host never supplies a storage path.
    pub credentials: Option<std::path::PathBuf>,
    pub command: Arc<dyn Fn() -> crate::proc::Command + Send + Sync>,
    pub log: Logger,
    pub limits: Limits,
}

pub struct Snapshot {
    pub pid: Option<u32>,
    pub plugins: Vec<Outcome>,
    pub loads: Arc<RwLock<Loads>>,
    pub(super) rpc: Option<(Arc<rpc::Channel>, Arc<rpc::Capacity>)>,
    successful_call: Arc<AtomicBool>,
}

impl Snapshot {
    fn idle() -> Self {
        Self {
            pid: None,
            plugins: vec![],
            loads: Arc::default(),
            rpc: None,
            successful_call: Arc::default(),
        }
    }
    /// Re-listing can create a fresh snapshot of the same running Bun pipe.
    pub fn same_generation(&self, other: &Self) -> bool {
        match (&self.rpc, &other.rpc) {
            (Some((a, _)), Some((b, _))) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// E2 reports a completed ordinary RPC against the generation that served it.
    pub fn record_call_success(&self) {
        self.successful_call.store(true, Ordering::Relaxed);
    }
}

enum Action {
    Get,
    Reload(Init),
    Options(ProviderOptions, Instant),
}
type Reply = Result<Snapshot, Failure>;
struct Request {
    action: Action,
    reply: oneshot::Sender<Reply>,
}

/// One owner serializes generation changes. Dropping the last sender also
/// requests a drain. The gateway should await shutdown before leaving Tokio.
#[derive(Clone)]
pub struct Host {
    requests: mpsc::Sender<Request>,
    stop: watch::Sender<bool>,
    stopped: watch::Receiver<Option<Result<(), Failure>>>,
    options: Duration,
    capacity: Arc<rpc::Capacity>,
}
impl Host {
    pub fn quiet_in(&self) -> Duration {
        self.capacity.quiet_in()
    }
    pub fn active_calls(&self) -> (usize, usize) {
        self.capacity.active()
    }
    pub fn new(launch: Launch, init: Init) -> Self {
        let limits = launch.limits;
        Self::build(init, limits, startup::Source::Fixed(launch))
    }
    pub(super) fn managed(init: Init, runtime: bun::Runtime, log: Logger) -> Self {
        Self::build(
            init,
            Limits::default(),
            startup::Source::Managed(Box::new(runtime), log),
        )
    }
    fn build(init: Init, limits: Limits, source: startup::Source) -> Self {
        let (requests, rx) = mpsc::channel(64);
        let (stop, closing) = watch::channel(false);
        let (finished, stopped) = watch::channel(None);
        let options = limits.options;
        let capacity = Arc::<rpc::Capacity>::default();
        let shared = capacity.clone();
        let shutdown = closing.clone();
        tokio::spawn(async move {
            let mut owner = Owner {
                capacity: shared,
                shutdown,
                source,
                limits,
                init,
                running: None,
                skipped: BTreeMap::new(),
                crashes: 0,
                retiring: JoinSet::new(),
                failed: false,
            };
            owner.run(rx, closing).await;
            owner.retire();
            while let Some(result) = owner.retiring.join_next().await {
                owner.failed |= !matches!(result, Ok(Ok(())));
            }
            finished.send_replace(Some(if owner.failed {
                Err(Failure::Sweep)
            } else {
                Ok(())
            }));
        });
        Self {
            requests,
            stop,
            stopped,
            options,
            capacity,
        }
    }
    async fn request(&self, action: Action) -> Reply {
        if *self.stop.borrow() {
            return Err(Failure::Stopped);
        }
        let (reply, wait) = oneshot::channel();
        self.requests
            .try_send(Request { action, reply })
            .map_err(|e| match e {
                mpsc::error::TrySendError::Closed(_) => Failure::Stopped,
                mpsc::error::TrySendError::Full(_) => Failure::Busy,
            })?;
        wait.await.unwrap_or(Err(Failure::Stopped))
    }
    pub async fn get(&self) -> Reply {
        self.request(Action::Get).await
    }
    pub async fn reload(&self, init: Init) -> Reply {
        self.request(Action::Reload(init)).await
    }
    pub async fn set_provider_options(&self, options: ProviderOptions) -> Reply {
        let end = Instant::now() + self.options;
        timeout_at(end, self.request(Action::Options(options, end)))
            .await
            .unwrap_or(Err(Failure::Timeout))
    }
    pub async fn shutdown(&self) -> Result<(), Failure> {
        self.stop.send_replace(true);
        let mut stopped = self.stopped.clone();
        let done = stopped
            .wait_for(Option::is_some)
            .await
            .map_err(|_| Failure::Stopped)?;
        done.unwrap_or(Err(Failure::Stopped))
    }
}

struct Owner {
    capacity: Arc<rpc::Capacity>,
    shutdown: watch::Receiver<bool>,
    source: startup::Source,
    limits: Limits,
    init: Init,
    running: Option<Running>,
    skipped: BTreeMap<usize, String>,
    crashes: usize,
    retiring: JoinSet<Result<(), Failure>>,
    failed: bool,
}
impl Owner {
    fn detach(&mut self) -> Option<Running> {
        let host = self.running.take()?;
        self.capacity.running.store(false, Ordering::Release);
        if host.started.elapsed() >= self.limits.stable
            || host.successful_call.load(Ordering::Relaxed)
        {
            self.crashes = 0;
        }
        Some(host)
    }
    fn retire(&mut self) {
        if let Some(host) = self.detach() {
            host.session.rpc.retire();
            self.retiring
                .spawn(host.session.drain(self.limits, self.shutdown.clone()));
        }
    }
    async fn crash(&mut self) {
        let host = self.detach();
        self.crashes += 1;
        if let Some(host) = host {
            host.session.rpc.finish(Failure::Exit);
            if host.session.reap().await.is_err() {
                self.failed = true;
            }
        }
    }
    async fn run(&mut self, mut rx: mpsc::Receiver<Request>, mut closing: watch::Receiver<bool>) {
        loop {
            if *closing.borrow() {
                break;
            }
            if self.running.as_ref().is_some_and(|h| h.session.heavy) {
                self.retire();
            }
            tokio::select! {
                _=closing.changed()=>break,
                Some(result)=self.retiring.join_next(), if !self.retiring.is_empty()=>self.failed|=!matches!(result,Ok(Ok(()))),
                frame=async {self.running.as_mut().expect("active").session.recv().await}, if self.running.is_some()=> {
                    if frame.and_then(|f|self.running.as_mut().expect("active").session.event(f)).is_err() {self.crash().await;}
                }
                request=rx.recv()=> {
                    let Some(Request{action,reply})=request else {break;};
                    if reply.is_closed() {continue;}
                    let answer = self.handle(action, &mut closing).await;
                    let _=reply.send(answer);
                }
            }
        }
    }
    async fn handle(&mut self, action: Action, closing: &mut watch::Receiver<bool>) -> Reply {
        if self.failed {
            return Err(Failure::Sweep);
        }
        if let Action::Reload(ref init) = action {
            self.retire();
            self.init = init.clone();
            self.skipped.clear();
            self.crashes = 0;
        }
        // 0.1.17 only sends setProviderOptions to an existing host. Otherwise
        // the first init reads the saved switches, without starting Bun here.
        if self.running.is_none()
            && let Action::Options(ref options, end) = action
        {
            if Instant::now() >= end {
                return Err(Failure::Timeout);
            }
            self.init.provider_options = options.clone();
            self.crashes = 0;
            return Ok(Snapshot::idle());
        }
        if self.init.plugins.is_empty() {
            return Ok(Snapshot::idle());
        }
        if self.crashes >= MAX_CRASHES {
            return Err(Failure::Suspended);
        }
        if self.running.is_none() {
            let prepared = tokio::select! {
                _ = closing.changed() => return Err(Failure::Stopped),
                result = self.source.prepare() => result?,
            };
            match prepared.start(&self.init, &mut self.skipped, closing).await {
                Ok(host) => {
                    self.capacity.running.store(true, Ordering::Release);
                    self.running = Some(host);
                }
                Err(error) => {
                    self.failed = error == Failure::Sweep;
                    self.crashes += 1;
                    return Err(error);
                }
            }
        }
        let h = self.running.as_mut().expect("started");
        if let Action::Options(options, end) = action {
            if Instant::now() >= end {
                return Err(Failure::Timeout);
            }
            let result = tokio::select! {
                _ = closing.changed() => return Err(Failure::Stopped),
                result = h.session.options(options.clone(), end, self.limits) => result,
            };
            match result {
                Ok(()) => {
                    self.init.provider_options = options;
                    self.crashes = 0;
                }
                Err((error, alive)) => {
                    if !alive {
                        self.crash().await;
                    }
                    return Err(error);
                }
            }
        }
        Ok(Snapshot {
            pid: h.session.child.id(),
            plugins: h.reports.clone(),
            loads: h.session.loads.clone(),
            rpc: Some((h.session.rpc.clone(), self.capacity.clone())),
            successful_call: h.successful_call.clone(),
        })
    }
}

impl Session {
    async fn wait_for(&mut self, id: Id, probe: bool, end: Instant) -> Result<(), Failure> {
        loop {
            if Instant::now() >= end {
                return Err(Failure::Timeout);
            }
            match timeout_at(end, self.recv())
                .await
                .map_err(|_| Failure::Timeout)??
            {
                FromHost::OptionsSet { id: got, .. } if got < id => continue,
                FromHost::OptionsSet { id: got, .. } if got == id && !probe => return Ok(()),
                FromHost::Pong { id: got, .. } if got == id && probe => return Ok(()),
                FromHost::Error {
                    id: got, reason, ..
                } if got == id => {
                    if let Some(why) = reason {
                        (self.log)(&diagnostic(&why));
                    }
                    return Err(Failure::Rejected);
                }
                other => self.event(other)?,
            }
        }
    }
    async fn options(
        &mut self,
        options: ProviderOptions,
        end: Instant,
        limits: Limits,
    ) -> Result<(), (Failure, bool)> {
        let v = Version::V1;
        let id = self.id().map_err(|e| (e, false))?;
        let result = async {
            self.send(ToHost::SetProviderOptions { v, id, options }, end)
                .await?;
            self.wait_for(id, false, end).await
        }
        .await;
        if result != Err(Failure::Timeout) {
            return result.map_err(|e| (e, e == Failure::Rejected));
        }
        self.cancelled_through = id.get();
        let end = Instant::now() + limits.probe;
        let _ = self.send(ToHost::Abort { v, id }, end).await;
        let id = self.id().map_err(|e| (e, false))?;
        let alive = self.send(ToHost::Ping { v, id }, end).await.is_ok()
            && self.wait_for(id, true, end).await.is_ok();
        Err((Failure::Timeout, alive))
    }
    async fn drain(
        mut self,
        limits: Limits,
        mut closing: watch::Receiver<bool>,
    ) -> Result<(), Failure> {
        let end = Instant::now() + RETIRE_TIMEOUT;
        let channel = self.rpc.clone();
        while !channel.empty() && !*closing.borrow() {
            tokio::select! {
                biased;
                _ = closing.changed() => break,
                _ = tokio::time::sleep_until(end) => break,
                _ = channel.drained.notified() => continue,
                next = self.recv() => {
                    if next.and_then(|frame| self.event(frame)).is_err() { return self.reap().await; }
                }
            }
        }
        self.stop(limits).await
    }
    pub(super) async fn stop(mut self, limits: Limits) -> Result<(), Failure> {
        self.rpc.finish(Failure::Stopped);
        let start = Instant::now();
        let normal = start + limits.stop;
        let hard = start + limits.renewal;
        let id = self.id()?;
        let _ = self
            .send(ToHost::Shutdown { v: Version::V1, id }, normal)
            .await;
        let mut end = if self.renewing > 0 { hard } else { normal };
        loop {
            if Instant::now() >= end {
                break;
            }
            match timeout_at(end, self.recv()).await {
                Ok(Ok(FromHost::Stopped { id: got, .. })) if got == id && self.renewing == 0 => {
                    let _ = timeout_at(end, self.child.wait()).await;
                    break;
                }
                Ok(Ok(frame)) => {
                    let saving = self.renewing > 0;
                    let _ = self.event(frame);
                    if self.renewing > 0 {
                        end = hard;
                    } else if saving {
                        // The normal deadline may already have elapsed. Only a
                        // real transition to zero earns time to drain and exit.
                        end = hard.min(Instant::now() + limits.stop);
                    }
                }
                _ => break,
            }
        }
        self.reap_until(end).await
    }
}

use super::{
    Network, Operation, blocking,
    callback::{self, Browser, Destination, Loopback},
    lock,
};
use crate::{
    live::Runtime,
    management::login::{
        AccountLogin, CallbackBlocked, LoginInput, LoginMethod, LoginProxy, LoginState,
    },
};
use moepie_core::{
    accounts::{AccountKey, SavedLogin},
    clock::Timestamp,
    logins::{Connection, Error, Naming, Receipt, Secret, Ticket, Warning, nonce, proxy::Choice},
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{Notify, oneshot, watch},
    time::{Instant, sleep, sleep_until, timeout},
};

#[derive(Clone, Eq, Hash, PartialEq)]
pub struct Scope {
    pub session: String,
    pub target: AccountKey,
}
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Method {
    Browser,
    Device,
}
pub enum Grant<'a> {
    Code(&'a str),
    Device(&'a Secret),
}
pub enum Poll {
    Pending,
    SlowDown,
    Approved(Secret),
}
pub enum Challenge {
    #[doc(hidden)]
    External(super::claude::External),
    Bound {
        url: String,
        redirect: String,
        link_only: bool,
        verifier: Secret,
        listener: Loopback,
    },
    Browser {
        url: String,
        redirect: String,
        link_only: bool,
        paste_only: bool,
        verifier: Secret,
    },
    Device {
        url: String,
        code: String,
        poll: Secret,
        interval: Duration,
        expires: Duration,
    },
}
/// An optional, attempt-specific snapshot. Recheck the local login before
/// activating the committed key. This runs on a blocking thread without locks.
pub trait Activation: Send + Sync {
    fn activate(self: Box<Self>, key: &AccountKey) -> Result<(), Error>;
}

/// Trusted adapter. URLs and display codes are public only to the initiator.
/// Never include the polling secret or PKCE verifier in either. Decode saved
/// identity locally, without IO, while the two writer locks are held.
pub trait Adapter: Send + Sync {
    fn prepare_activation(
        &self,
        _root: &std::path::Path,
        _target: &AccountKey,
    ) -> Result<Option<Box<dyn Activation>>, Error> {
        Ok(None)
    }
    fn local_codex(&self) -> Option<&moepie_core::accounts::codex::Codex> {
        None
    }
    fn preferred(&self) -> Method {
        Method::Device
    }
    fn begin<'a>(
        &'a self,
        net: &'a Network,
        method: Method,
        state: &'a str,
    ) -> Operation<'a, Challenge>;
    fn exchange<'a>(
        &'a self,
        net: &'a Network,
        grant: Grant<'a>,
        verifier: Option<&'a Secret>,
    ) -> Operation<'a, Poll>;
    fn identify<'a>(&'a self, net: &'a Network, token: Secret) -> Operation<'a, Connection>;
    fn seat(&self, row: &SavedLogin) -> Result<String, Error>;
    /// Explicit opt-in for providers whose distinct seats can share a name.
    fn naming(&self) -> Option<Naming> {
        None
    }
}
fn proxy(input: LoginProxy) -> Choice {
    match input {
        LoginProxy::Global {} => Choice::Global,
        LoginProxy::Provider {} => Choice::Provider,
        LoginProxy::Direct {} => Choice::Direct,
        LoginProxy::Account { account_id } => Choice::Account(account_id),
        LoginProxy::Custom { url } => Choice::Custom(url),
    }
}
const BROWSER_TIMEOUT: Duration = Duration::from_secs(600);
const LIMIT: Duration = Duration::from_secs(900);
const OPEN: u8 = 0;
const COMMIT: u8 = 1;
const CANCELED: u8 = 2;
const EXPIRED: u8 = 3;
const FINISHED: u8 = 4;
struct Pending {
    url: String,
    code: Option<String>,
    link_only: bool,
    port: Option<u16>,
    blocked: Option<CallbackBlocked>,
    destination: Option<Arc<Destination>>,
    external: Option<Arc<super::claude::Paste>>,
}
impl Pending {
    fn validate_display(&self) -> Result<(), Error> {
        let url = reqwest::Url::parse(&self.url).map_err(|_| Error::Unavailable)?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || self.url.chars().any(char::is_control)
            || self
                .code
                .as_ref()
                .is_some_and(|c| c.chars().any(char::is_control))
        {
            return Err(Error::Unavailable);
        }
        Ok(())
    }
}
struct Attempt {
    scope: Scope,
    method: Method,
    id: String,
    label: &'static str,
    expires: Timestamp,
    deadline: Instant,
    phase: AtomicU8,
    stop: Notify,
    done: watch::Sender<bool>,
    pending: Mutex<Option<Pending>>,
    result: Mutex<Option<Result<Receipt, Error>>>,
}
struct Work {
    activation: Option<Box<dyn Activation>>,
    local: Option<moepie_core::accounts::codex::Pending>,
    ticket: Ticket,
    net: Network,
    adapter: Arc<dyn Adapter>,
    runtime: Arc<Runtime>,
}
impl Work {
    fn prepare(
        runtime: Arc<Runtime>,
        adapter: Arc<dyn Adapter>,
        target: AccountKey,
        revision: Option<String>,
        choice: Option<LoginProxy>,
    ) -> Result<Self, Error> {
        runtime.reload().map_err(|_| Error::Storage)?;
        let frame = runtime.pin();
        let (ticket, local, activation) = if let Some(codex) = adapter.local_codex() {
            let (ticket, local) =
                super::codex::prepare(&runtime, codex, target, revision, choice.map(proxy))?;
            (ticket, local, None)
        } else if target.provider == moepie_core::accounts::claude::ID
            && let Some(claude) = &runtime.claude
        {
            let ticket = claude.ticket(
                &frame,
                target.clone(),
                (revision, choice.map(proxy)),
                runtime.clock.now(),
            )?;
            let activation = adapter.prepare_activation(&runtime.root, &target)?;
            (ticket, None, activation)
        } else {
            let library = frame.accounts.clone().ok_or(Error::Storage)?;
            let revision = match revision {
                Some(explicit) => explicit,
                None => frame
                    .generation
                    .providers
                    .get(&target.provider)
                    .ok_or(Error::Missing)?
                    .revision(),
            };
            let ticket = Ticket::begin(library, target.clone(), revision, choice.map(proxy))?;
            let activation = adapter.prepare_activation(&runtime.root, &target)?;
            (ticket, None, activation)
        };
        let net = Network::new(frame.connections.clients.clone(), ticket.route());
        Ok(Self {
            activation,
            local,
            ticket,
            net,
            adapter,
            runtime,
        })
    }
}
enum Input {
    External(super::claude::External),
    Browser {
        receive: oneshot::Receiver<Result<String, Error>>,
        verifier: Secret,
        destination: Arc<Destination>,
    },
    Device {
        poll: Secret,
        interval: Duration,
    },
}
#[derive(Default)]
struct Attempts {
    closed: bool,
    entries: HashMap<String, Arc<Attempt>>,
    starting: HashMap<Scope, watch::Sender<bool>>,
}

struct Reservation<'a> {
    host: &'a SignIns,
    scope: Scope,
}
impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if let Some(done) = lock(&self.host.attempts).starting.remove(&self.scope) {
            done.send_replace(true);
        }
    }
}
/// Owned by exactly one gateway. Session identifiers come from the trusted
/// transport, never from a login request body.
pub struct SignIns {
    runtime: Arc<Runtime>,
    adapters: HashMap<String, Arc<dyn Adapter>>,
    attempts: Mutex<Attempts>,
    bind: callback::Bind,
    closed: watch::Sender<bool>,
}
impl SignIns {
    pub fn new(runtime: Arc<Runtime>, adapters: HashMap<String, Arc<dyn Adapter>>) -> Self {
        Self {
            runtime,
            adapters,
            attempts: Mutex::default(),
            bind: callback::bind,
            closed: watch::channel(false).0,
        }
    }
    #[doc(hidden)]
    pub fn with_listener(mut self, bind: fn(u16) -> std::io::Result<TcpListener>) -> Self {
        self.bind = bind;
        self
    }
    pub async fn start(
        &self,
        scope: Scope,
        revision: String,
        input: LoginInput,
    ) -> Result<AccountLogin, Error> {
        if scope.target.id.is_empty() {
            return Err(Error::Missing);
        }
        self.launch(scope, Some(revision), input).await
    }
    /// Only the local CLI may add without an existing management account.
    pub async fn add(&self, scope: Scope, method: Option<Method>) -> Result<AccountLogin, Error> {
        if !scope.target.id.is_empty() {
            return Err(Error::Conflict);
        }
        let adapter = self
            .adapters
            .get(&scope.target.provider)
            .ok_or(Error::Unavailable)?;
        let method = method.unwrap_or_else(|| adapter.preferred()).into();
        self.launch(
            scope,
            None,
            LoginInput {
                method,
                proxy: None,
            },
        )
        .await
    }
    async fn launch(
        &self,
        scope: Scope,
        revision: Option<String>,
        input: LoginInput,
    ) -> Result<AccountLogin, Error> {
        if scope.session.is_empty() {
            return Err(Error::Missing);
        }
        let _reservation = self.reserve(&scope)?;
        let adapter = self
            .adapters
            .get(&scope.target.provider)
            .cloned()
            .ok_or(Error::Unavailable)?;
        let runtime = self.runtime.clone();
        let target = scope.target.clone();
        let mut work =
            blocking(move || Work::prepare(runtime, adapter, target, revision, input.proxy))
                .await?;
        let method = match input.method {
            LoginMethod::Browser => Method::Browser,
            LoginMethod::Device => Method::Device,
        };
        let state = nonce()?;
        let mut closed = self.closed.subscribe();
        work.net.launch = Some(closed.clone());
        let challenge = tokio::select! {
            biased;
            _ = closed.wait_for(|v| *v) => return Err(Error::Unavailable),
            result = timeout(Duration::from_secs(45), work.adapter.begin(&work.net, method, &state)) => result.map_err(|_| Error::Timeout)??,
        };
        work.net.launch = None;
        let (pending, source, ttl) = challenge.prepare(method, state, self.bind)?;
        let attempt = Arc::new(Attempt {
            scope,
            method,
            id: nonce()?,
            label: work.ticket.route().label(),
            deadline: Instant::now() + ttl,
            expires: self
                .runtime
                .clock
                .now()
                .checked_add(ttl)
                .map_err(|_| Error::Expired)?,
            phase: AtomicU8::new(OPEN),
            stop: Notify::new(),
            done: watch::channel(false).0,
            pending: Mutex::new(Some(pending)),
            result: Mutex::new(None),
        });
        let reply = attempt.status();
        {
            let mut all = lock(&self.attempts);
            if all.closed {
                return Err(Error::Unavailable);
            }
            all.entries.insert(attempt.id.clone(), attempt.clone());
        }
        tokio::spawn(async move {
            attempt.run(work, source).await;
        });
        Ok(reply)
    }
    fn reserve(&self, scope: &Scope) -> Result<Reservation<'_>, Error> {
        let mut all = lock(&self.attempts);
        if all.closed {
            return Err(Error::Unavailable);
        }
        all.entries
            .retain(|_, a| !*a.done.borrow() || Instant::now() < a.deadline + LIMIT);
        if all.entries.len() + all.starting.len() >= 256
            || all.starting.contains_key(scope)
            || all
                .entries
                .values()
                .any(|a| a.scope == *scope && matches!(a.phase.load(SeqCst), OPEN | COMMIT))
        {
            return Err(Error::Busy);
        }
        all.starting.insert(scope.clone(), watch::channel(false).0);
        Ok(Reservation {
            host: self,
            scope: scope.clone(),
        })
    }
    fn get(&self, scope: &Scope, id: &str) -> Result<Arc<Attempt>, Error> {
        lock(&self.attempts)
            .entries
            .get(id)
            .filter(|a| a.scope == *scope)
            .cloned()
            .ok_or(Error::Missing)
    }
    pub fn status(&self, scope: &Scope, id: &str) -> Result<AccountLogin, Error> {
        Ok(self.get(scope, id)?.status())
    }
    pub fn warning(&self, scope: &Scope, id: &str) -> Result<Option<Warning>, Error> {
        let a = self.get(scope, id)?;
        Ok(match lock(&a.result).as_ref() {
            Some(Ok(r)) => r.warning,
            _ => None,
        })
    }
    pub fn submit(&self, scope: &Scope, id: &str, url: &str) -> Result<AccountLogin, Error> {
        let a = self.get(scope, id)?;
        a.expire();
        let (destination, external) = lock(&a.pending)
            .as_ref()
            .map(|p| (p.destination.clone(), p.external.clone()))
            .ok_or(Error::Callback)?;
        if let Some(paste) = external {
            paste.accept(url)?;
        } else {
            destination.ok_or(Error::Callback)?.accept(url)?;
        }
        Ok(a.status())
    }
    pub fn cancel(&self, scope: &Scope, id: &str) -> Result<AccountLogin, Error> {
        let a = self.get(scope, id)?;
        a.expire();
        a.stop(CANCELED);
        Ok(a.status())
    }
    pub async fn wait_done(&self, scope: &Scope, id: &str) -> Result<(), Error> {
        let a = self.get(scope, id)?;
        let _ = a.done.subscribe().wait_for(|done| *done).await;
        Ok(())
    }
    pub async fn shutdown(&self) {
        let (all, starting) = {
            let mut all = lock(&self.attempts);
            all.closed = true;
            (
                all.entries.values().cloned().collect::<Vec<_>>(),
                all.starting
                    .values()
                    .map(watch::Sender::subscribe)
                    .collect::<Vec<_>>(),
            )
        };
        self.closed.send_replace(true);
        for a in &all {
            a.stop(CANCELED);
        }
        for mut done in starting {
            let _ = done.wait_for(|done| *done).await;
        }
        for a in all {
            let _ = a.done.subscribe().wait_for(|done| *done).await;
        }
        // Dropping begin releases its reservation before a detached child
        // finishes cleanup. No new launches can subscribe after this drain.
        self.closed.closed().await;
    }
}
impl From<Method> for LoginMethod {
    fn from(m: Method) -> Self {
        match m {
            Method::Device => Self::Device,
            Method::Browser => Self::Browser,
        }
    }
}
impl Challenge {
    fn prepare(
        self,
        method: Method,
        state: String,
        bind: callback::Bind,
    ) -> Result<(Pending, Input, Duration), Error> {
        let (challenge, reserved) = match self {
            Self::Bound {
                url,
                redirect,
                link_only,
                verifier,
                listener,
            } => (
                Self::Browser {
                    url,
                    redirect,
                    link_only,
                    verifier,
                    paste_only: false,
                },
                Some(listener),
            ),
            other => (other, None),
        };
        let (public, source, ttl) = match challenge {
            Self::External(flow) if method == Method::Browser => {
                let public = Pending {
                    url: flow.paste.link.address.clone(),
                    code: None,
                    link_only: false,
                    port: flow.paste.link.port(),
                    blocked: None,
                    destination: None,
                    external: Some(flow.paste.clone()),
                };
                (public, Input::External(flow), BROWSER_TIMEOUT)
            }
            Self::Device {
                url,
                code,
                poll,
                interval,
                expires,
            } if method == Method::Device && !poll.0.is_empty() && !code.is_empty() => {
                let public = Pending {
                    url,
                    code: Some(code),
                    link_only: true,
                    port: None,
                    blocked: None,
                    destination: None,
                    external: None,
                };
                (
                    public,
                    Input::Device {
                        poll,
                        interval: interval.max(Duration::from_secs(1)),
                    },
                    expires.min(LIMIT),
                )
            }
            Self::Browser {
                url,
                redirect,
                link_only,
                paste_only,
                verifier,
            } if method == Method::Browser => {
                let b = Browser::prepare(redirect, state, paste_only, bind, reserved)?;
                let destination = Arc::new(b.destination);
                let public = Pending {
                    url,
                    code: None,
                    link_only,
                    port: b.port,
                    blocked: b.blocked,
                    destination: Some(destination.clone()),
                    external: None,
                };
                (
                    public,
                    Input::Browser {
                        receive: b.receive,
                        verifier,
                        destination,
                    },
                    BROWSER_TIMEOUT,
                )
            }
            _ => return Err(Error::Unavailable),
        };
        if ttl.is_zero() {
            return Err(Error::Expired);
        }
        public.validate_display()?;
        Ok((public, source, ttl))
    }
}
impl Attempt {
    fn stop(&self, reason: u8) {
        if self
            .phase
            .compare_exchange(OPEN, reason, SeqCst, SeqCst)
            .is_ok()
        {
            if let Some(destination) = lock(&self.pending).take().and_then(|p| p.destination) {
                destination.close();
            }
            self.stop.notify_one();
        }
    }
    fn expire(&self) {
        if Instant::now() >= self.deadline {
            self.stop(EXPIRED);
        }
    }
    fn claim(&self) -> bool {
        if Instant::now() >= self.deadline {
            return false;
        }
        self.phase
            .compare_exchange(OPEN, COMMIT, SeqCst, SeqCst)
            .is_ok()
    }
    fn status(&self) -> AccountLogin {
        self.expire();
        let mut reply = AccountLogin {
            login_id: self.id.clone(),
            account_id: String::new(),
            method: self.method.into(),
            state: LoginState::Pending,
            sign_in_url: None,
            device_code: None,
            expires_at: None,
            link_only: false,
            paste_callback: false,
            callback_port: None,
            callback_blocked: None,
            proxy_label: self.label.into(),
            failure: None,
        };
        let result = lock(&self.result);
        match self.phase.load(SeqCst) {
            EXPIRED => reply.state = LoginState::Expired,
            CANCELED => reply.state = LoginState::Canceled,
            FINISHED => match result.as_ref() {
                Some(Ok(receipt)) => {
                    reply.state = LoginState::Connected;
                    reply.account_id = receipt.key.id.clone();
                }
                Some(Err(Error::Expired)) => reply.state = LoginState::Expired,
                Some(Err(e)) => {
                    reply.state = LoginState::Failed;
                    reply.failure = Some(e.to_string());
                }
                None => unreachable!(),
            },
            OPEN => {
                if let Some(p) = lock(&self.pending).as_ref() {
                    reply.sign_in_url = Some(p.url.clone());
                    reply.device_code = p.code.clone();
                    reply.link_only = p.link_only;
                    reply.expires_at = Some(self.expires.to_string());
                    reply.paste_callback = p.destination.as_ref().is_some_and(|d| d.waiting())
                        || p.external.as_ref().is_some_and(|d| d.waiting());
                    if p.external.is_some()
                        || p.blocked.is_some()
                        || p.destination.as_ref().is_some_and(|d| d.listening())
                    {
                        reply.callback_port = p.port;
                    }
                    reply.callback_blocked = p.blocked.as_ref().map(|b| match b {
                        CallbackBlocked::Busy => CallbackBlocked::Busy,
                        CallbackBlocked::Reserved => CallbackBlocked::Reserved,
                    });
                }
            }
            _ => {}
        }
        reply
    }
    async fn run(self: Arc<Self>, work: Work, input: Input) {
        let this = self.clone();
        let task = tokio::spawn(async move { this.execute(work, input).await });
        let result = task.await.unwrap_or(Err(Error::Unavailable));
        self.expire();
        let mut slot = lock(&self.result);
        *slot = Some(result);
        let _ = self.phase.try_update(SeqCst, SeqCst, |v| {
            matches!(v, OPEN | COMMIT).then_some(FINISHED)
        });
        lock(&self.pending).take();
        self.done.send_replace(true);
    }
    async fn execute(self: Arc<Self>, work: Work, input: Input) -> Result<Receipt, Error> {
        let connection = match input {
            Input::External(flow) => flow.finish(&self.stop, self.deadline).await?,
            other => tokio::select! {
                biased;
                _=self.stop.notified()=>return Err(Error::Canceled),
                _=sleep_until(self.deadline)=>return Err(Error::Expired),
                result=work.connect(other)=>result?,
            },
        };
        lock(&self.pending).take();
        // Never drop a running blocking writer. Cancellation still competes
        // with claim while it waits for either writer lock. Shutdown drains it.
        blocking(move || {
            if let Some(local) = work.local {
                return local.commit(work.ticket, connection, work.runtime.clock.now(), || {
                    self.claim()
                });
            }
            let mut receipt = work.ticket.with_naming(work.adapter.naming()).commit(
                connection,
                work.runtime.clock.now(),
                |r| work.adapter.seat(r),
                || self.claim(),
            )?;
            if let Some(activation) = work.activation
                && activation.activate(&receipt.key).is_err()
            {
                receipt.warning = Some(if receipt.warning.is_some() {
                    Warning::ProxyNotSavedAndNotActivated
                } else {
                    Warning::NotActivated
                });
            }
            Ok(receipt)
        })
        .await
    }
}
impl Work {
    async fn connect(&self, input: Input) -> Result<Connection, Error> {
        let token = match input {
            Input::External(_) => return Err(Error::Unavailable),
            Input::Browser {
                mut receive,
                verifier,
                destination,
            } => {
                let answer = tokio::select! {
                    biased;
                    _ = destination.listen() => receive.await,
                    result = &mut receive => result,
                };
                destination.close();
                self.code(answer.map_err(|_| Error::Callback)??, verifier)
                    .await?
            }
            Input::Device { poll, mut interval } => loop {
                sleep(interval.min(LIMIT)).await;
                match self
                    .adapter
                    .exchange(&self.net, Grant::Device(&poll), None)
                    .await?
                {
                    Poll::Pending => {}
                    Poll::SlowDown => interval = interval.saturating_add(Duration::from_secs(5)),
                    Poll::Approved(token) => break token,
                }
            },
        };
        self.adapter.identify(&self.net, token).await
    }
    async fn code(&self, code: String, verifier: Secret) -> Result<Secret, Error> {
        match self
            .adapter
            .exchange(&self.net, Grant::Code(&code), Some(&verifier))
            .await?
        {
            Poll::Approved(token) => Ok(token),
            _ => Err(Error::Refused),
        }
    }
}

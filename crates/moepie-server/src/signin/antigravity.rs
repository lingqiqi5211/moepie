//! agy provides the unified grant and rotates it inside an isolated home.
mod legacy;

use super::{
    Adapter, Challenge, Credential, Grant, Material, Method, Network, Operation, Poll, Refresh,
    Registry, Rotation, blocking, child_proxy::ChildProxy, lock,
};
use crate::live::{Frame, Runtime};
pub(crate) use legacy::LegacyClient;
use moepie_core::{
    accounts::{
        AccountKey, Discovery, Library, SavedLogin, Store, StoredSource,
        antigravity::{
            self, Cli, Desktop, GuardStatus, Home, Location, LoginChange, Saved, Switch,
            SwitchNotice, Token, Track,
        },
    },
    clock::Clock,
    logins::{Connection, Error, Secret, Ticket, proxy::Choice},
    proc::Child,
};
use moepie_protocol::vendor;
use reqwest::Url;
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    sync::{Notify, oneshot, watch},
    task::JoinHandle,
    time::{Instant, sleep_until, timeout},
};

pub(crate) struct Login {
    root: PathBuf,
    cli: Cli,
    clock: Arc<dyn Clock>,
}

impl Login {
    pub(crate) fn new(root: PathBuf, cli: Cli, clock: Arc<dyn Clock>) -> Self {
        Self { root, cli, clock }
    }

    pub(super) fn ticket(
        &self,
        frame: &Frame,
        target: AccountKey,
        revision: Option<String>,
        proxy: Option<Choice>,
    ) -> Result<Ticket, Error> {
        if !available(frame, self.clock.now()) {
            return Err(Error::Revision);
        }
        if let Some(provider) = frame.generation.local_inputs.get(antigravity::ID) {
            let library = frame.accounts.clone().ok_or(Error::Storage)?;
            if frame.antigravity_virtual {
                return Ticket::begin_virtual_antigravity(library, target, revision, proxy);
            }
            return Ticket::begin(
                library,
                target,
                revision.unwrap_or_else(|| provider.revision()),
                proxy,
            );
        }
        if revision.is_some() || !target.id.is_empty() || proxy.is_some() {
            return Err(Error::Missing);
        }
        let source = Arc::new(StoredSource(antigravity::ID.into()));
        let library = Library::new(&self.root, self.clock.clone(), vec![source])?;
        Ticket::begin_virtual_antigravity(Arc::new(library), target, None, None)
    }

    pub(crate) async fn usage(&self, net: &Network, token: &Token) -> Result<Vec<u8>, Error> {
        let proxy = self.proxy(net).await?;
        let home = self.cli.home(&self.root)?;
        let report = home.report(token, |cmd| proxy.apply(cmd)).await;
        proxy.close().await;
        home.close()?;
        report
    }

    async fn proxy(&self, net: &Network) -> Result<ChildProxy, Error> {
        let target = Url::parse(vendor::GOOGLE_AUTHORIZE).map_err(|_| Error::Unavailable)?;
        timeout(
            Duration::from_secs(8),
            ChildProxy::choose(
                &net.clients,
                &target,
                net.choice.as_deref(),
                self.cli.shares_loopback(),
            ),
        )
        .await
        .map_err(|_| Error::Timeout)?
    }
}

pub(super) fn register(registry: &mut Registry, runtime: &Runtime) {
    if let Some(login) = &runtime.antigravity {
        registry.register(antigravity::ID, login.clone(), None);
    }
    registry.refresh.insert(
        antigravity::ID.into(),
        Arc::new(Renewal {
            clock: runtime.clock.clone(),
            cli: runtime.antigravity.clone(),
            legacy: runtime.legacy_antigravity.clone(),
            fixture: runtime.google_fixture,
        }),
    );
}

impl Adapter for Login {
    fn preferred(&self) -> Method {
        Method::Browser
    }
    fn begin<'a>(
        &'a self,
        net: &'a Network,
        method: Method,
        _: &'a str,
    ) -> Operation<'a, Challenge> {
        Box::pin(async move {
            if method != Method::Browser {
                return Err(Error::DeviceUnavailable);
            }
            let home = self.cli.home(&self.root)?;
            home.check_version().await?;
            let proxy = self.proxy(net).await?;
            let flow = External::start(home, proxy, net.launch.clone()).await?;
            Ok(Challenge::Antigravity(flow))
        })
    }
    fn exchange<'a>(
        &'a self,
        _: &'a Network,
        _: Grant<'a>,
        _: Option<&'a Secret>,
    ) -> Operation<'a, Poll> {
        Box::pin(async { Err(Error::Unavailable) })
    }
    fn identify<'a>(&'a self, _: &'a Network, _: Secret) -> Operation<'a, Connection> {
        Box::pin(async { Err(Error::Unavailable) })
    }
    fn seat(&self, row: &SavedLogin) -> Result<String, Error> {
        antigravity::seat(row)
    }
}

struct Renewal {
    clock: Arc<dyn Clock>,
    cli: Option<Arc<Login>>,
    legacy: Option<Arc<LegacyClient>>,
    fixture: Option<moepie_gateway::codex::host::Loopback>,
}

impl Refresh for Renewal {
    fn inspect(&self, row: &SavedLogin) -> Result<Credential, Error> {
        credential(&Saved::read(row)?.renewable(row, self.clock.now())?)
    }

    fn refresh<'a>(&'a self, net: &'a Network, row: &'a SavedLogin) -> Operation<'a, Rotation> {
        Box::pin(async move {
            let saved = Saved::read(row)?;
            let token = saved.renewable(row, self.clock.now())?;
            // Choose one owner before the exchange. Never retry a possibly
            // spent refresh token through another client after a failure.
            let fresh = match (&self.legacy, token.track()) {
                (Some(client), Track::Legacy) => {
                    let grant = client.refresh(net, &token, self.fixture).await?;
                    grant.apply(row, self.clock.now())?
                }
                _ => {
                    let login = self.cli.as_deref().ok_or(Error::Unavailable)?;
                    login.renew(net, &token).await?
                }
            };
            let material = match token.track() {
                Track::Legacy => Material::Auth {
                    auth: fresh.legacy_patch(row, self.clock.now())?,
                    plan: None,
                },
                Track::Unified => Material::Antigravity(saved.renewed(&fresh)?),
            };
            Ok(Rotation {
                material,
                credential: credential(&fresh)?,
            })
        })
    }
}

impl Login {
    async fn renew(&self, net: &Network, token: &Token) -> Result<Token, Error> {
        let proxy = self.proxy(net).await?;
        let home = self.cli.home(&self.root)?;
        let fresh = home
            .renew(token, |cmd| proxy.apply(cmd), || self.clock.now())
            .await;
        proxy.close().await;
        home.close()?;
        fresh
    }
}

fn credential(token: &Token) -> Result<Credential, Error> {
    Ok(Credential {
        observed: token.observed()?,
        access: Secret(token.auth().access_token.as_bytes().into()),
    })
}

/// Switch using the active desktop session's native store. The caller owns
/// authorization and process observations, including subsequent guard calls.
pub async fn switch_system(
    runtime: Arc<Runtime>,
    key: AccountKey,
    home: &Path,
    desktop: Desktop,
) -> Result<(AppliedSwitch, SwitchNotice), Error> {
    let (frame, saved) = switch_target(&runtime, &key).await?;
    let location = Location::system(home).await?;
    apply_switch(runtime, key, (frame, saved), location, desktop).await
}

/// Switch only after a fresh checkout, with a second exact record check under
/// the switch lock. The platform adapter is explicit so the Desktop slot is
/// probed by the selected platform policy and test runs can stay isolated.
pub async fn switch(
    runtime: Arc<Runtime>,
    key: AccountKey,
    location: Location,
    desktop: Desktop,
) -> Result<(AppliedSwitch, SwitchNotice), Error> {
    let target = switch_target(&runtime, &key).await?;
    apply_switch(runtime, key, target, location, desktop).await
}

async fn switch_target(
    runtime: &Arc<Runtime>,
    key: &AccountKey,
) -> Result<(Arc<Frame>, SavedLogin), Error> {
    let (runtime, key) = (runtime.clone(), key.clone());
    blocking(move || checkout(&runtime, &key)).await
}

async fn apply_switch(
    runtime: Arc<Runtime>,
    key: AccountKey,
    (frame, saved): (Arc<Frame>, SavedLogin),
    location: Location,
    desktop: Desktop,
) -> Result<(AppliedSwitch, SwitchNotice), Error> {
    let change = Switch::prepare(
        &runtime.root,
        location,
        &saved,
        desktop,
        runtime.clock.now(),
    )
    .await?;
    AppliedSwitch::commit(runtime, key, (frame, saved), change, None).await
}

pub struct AppliedSwitch {
    change: Switch,
    runtime: Arc<Runtime>,
    key: AccountKey,
    revision: String,
}

impl AppliedSwitch {
    async fn commit(
        runtime: Arc<Runtime>,
        key: AccountKey,
        (frame, saved): (Arc<Frame>, SavedLogin),
        change: Switch,
        previous: Option<&Switch>,
    ) -> Result<(Self, SwitchNotice), Error> {
        let revision = frame
            .generation
            .local_inputs
            .get(antigravity::ID)
            .ok_or(Error::Missing)?
            .revision();
        let mut applied = Self {
            change,
            runtime,
            key,
            revision,
        };
        let current = applied.checked_login();
        let check = async move {
            let (fresh, _) = current.await?;
            if fresh.record.get() != saved.record.get() {
                return Err(Error::Conflict);
            }
            Ok(())
        };
        let notice = applied.change.apply_after(previous, check).await?;
        Ok((applied, notice))
    }

    /// Carry the live guard into a new switch on the same store. Keep this
    /// guard if the new switch fails and the old credential state is restored.
    pub async fn switch_next(
        &self,
        key: AccountKey,
        desktop: Desktop,
    ) -> Result<(Self, SwitchNotice), Error> {
        let target = switch_target(&self.runtime, &key).await?;
        let change = self
            .change
            .prepare_next(&target.1, desktop, self.runtime.clock.now())
            .await?;
        Self::commit(
            self.runtime.clone(),
            key,
            target,
            change,
            Some(&self.change),
        )
        .await
    }

    pub fn confirmed_login_change(&self) -> Option<LoginChange> {
        self.change.confirmed_login_change()
    }

    pub fn has_displaced_logins(&self) -> bool {
        self.change.has_displaced_logins()
    }

    /// Retain the guard across a temporary keyring access error.
    pub async fn recheck_observed(&mut self) -> Result<GuardStatus, Error> {
        self.change.recheck_saved(true, self.checked_login()).await
    }

    /// A false process probe or a changed external login ends this guard.
    pub async fn recheck(mut self, displaced_process_alive: bool) -> Result<Option<Self>, Error> {
        let check = self.checked_login();
        let state = self
            .change
            .recheck_saved(displaced_process_alive, check)
            .await?;
        Ok((state == GuardStatus::Watching).then_some(self))
    }

    fn checked_login(
        &self,
    ) -> impl Future<Output = Result<(SavedLogin, moepie_core::clock::Timestamp), Error>> + use<>
    {
        let rt = self.runtime.clone();
        let key = self.key.clone();
        let revision = self.revision.clone();
        blocking(move || {
            let (frame, fresh) = checkout(&rt, &key)?;
            let provider = frame
                .generation
                .local_inputs
                .get(antigravity::ID)
                .ok_or(Error::Missing)?;
            if provider.revision() != revision || fresh.login.key != key {
                return Err(Error::Conflict);
            }
            Ok((fresh, rt.clock.now()))
        })
    }
}

fn checkout(runtime: &Runtime, key: &AccountKey) -> Result<(Arc<Frame>, SavedLogin), Error> {
    if key.provider != antigravity::ID {
        return Err(Error::Missing);
    }
    runtime.reload().map_err(|_| Error::Storage)?;
    let frame = runtime.pin();
    let providers = &frame.generation.local_inputs;
    if !available(&frame, runtime.clock.now()) {
        return Err(Error::Conflict);
    }
    let library = frame.accounts.as_ref().ok_or(Error::Storage)?;
    let now = runtime.clock.now();
    let before = library.snapshot(providers, now)?;
    if before.discovery != Discovery::Enabled {
        return Err(Error::Storage);
    }
    let saved = library.saved(antigravity::ID)?.get(key)?;
    let after = library.snapshot(providers, now)?;
    if !Arc::ptr_eq(&before, &after) || !frame.same_local_accounts(&runtime.pin()) || saved.hidden {
        return Err(Error::Conflict);
    }
    Ok((frame, saved))
}

pub(super) fn available(frame: &Frame, now: moepie_core::clock::Timestamp) -> bool {
    frame.skipped.is_empty()
        && antigravity::eligible(&frame.generation.local_inputs)
        && frame
            .generation
            .settings
            .provider_off_until
            .get(antigravity::ID)
            .is_none_or(|until| *until <= now)
}

struct Link {
    address: String,
    redirect: Option<Url>,
    state: Option<String>,
}

impl Link {
    fn parse(address: &str) -> Option<Self> {
        let url = Url::parse(address).ok()?;
        if url.scheme() != "https"
            || url.host_str()? != vendor::GOOGLE_AUTHORIZE_HOST
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || !vendor::GOOGLE_AUTHORIZE_PATHS.contains(&url.path())
        {
            return None;
        }
        let mut redirect = None;
        let mut state = None;
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "redirect_uri" if redirect.is_none() => {
                    redirect = Some(Url::parse(&value).ok()?);
                }
                "state" if state.is_none() && !value.is_empty() => state = Some(value.into_owned()),
                "state" | "redirect_uri" => return None,
                _ => {}
            }
        }
        Some(Self {
            address: address.into(),
            redirect,
            state,
        })
    }

    fn paste(&self, input: &str) -> Result<String, Error> {
        if input.len() > 16_384 || input.chars().any(char::is_control) {
            return Err(Error::Callback);
        }
        let input = input.trim();
        let code = if let Ok(url) = Url::parse(input) {
            let redirect = self.redirect.as_ref().ok_or(Error::Callback)?;
            let mut base = url.clone();
            base.set_query(None);
            if base != *redirect || !url.username().is_empty() || url.password().is_some() {
                return Err(Error::Callback);
            }
            let mut state = None;
            let mut code = None;
            for (key, value) in url.query_pairs() {
                match key.as_ref() {
                    "code" if code.is_none() => code = Some(value.into_owned()),
                    "state" if state.is_none() => state = Some(value.into_owned()),
                    "code" | "state" | "error" => return Err(Error::Callback),
                    _ => {}
                }
            }
            if self.state != state {
                return Err(Error::Callback);
            }
            code.ok_or(Error::Callback)?
        } else {
            input.to_owned()
        };
        if code.is_empty()
            || code.len() > 4096
            || !code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
        {
            return Err(Error::Callback);
        }
        Ok(format!("{code}\n"))
    }
}

pub(super) struct Paste {
    link: Link,
    send: Mutex<Option<oneshot::Sender<String>>>,
}

impl Paste {
    pub(super) fn address(&self) -> &str {
        &self.link.address
    }

    pub(super) fn accept(&self, text: &str) -> Result<(), Error> {
        let code = self.link.paste(text)?;
        lock(&self.send)
            .take()
            .ok_or(Error::Callback)?
            .send(code)
            .map_err(|_| Error::Callback)
    }

    pub(super) fn waiting(&self) -> bool {
        lock(&self.send).as_ref().is_some_and(|s| !s.is_closed())
    }
}

pub struct External {
    pub(super) paste: Arc<Paste>,
    cancel: oneshot::Sender<()>,
    worker: JoinHandle<Result<Connection, Error>>,
}

impl External {
    async fn start(
        home: Home,
        proxy: ChildProxy,
        launch: Option<watch::Receiver<bool>>,
    ) -> Result<Self, Error> {
        let (offer, link) = oneshot::channel();
        let (send, receive) = oneshot::channel();
        let (cancel, stop) = oneshot::channel();
        let worker = tokio::spawn(async move {
            let _launch = launch;
            let result = run(&home, &proxy, offer, receive, stop).await;
            proxy.close().await;
            home.close()?;
            result
        });
        let Ok(link) = link.await else {
            return Err(worker
                .await
                .ok()
                .and_then(Result::err)
                .unwrap_or(Error::Unavailable));
        };
        Ok(Self {
            paste: Arc::new(Paste {
                link,
                send: Mutex::new(Some(send)),
            }),
            cancel,
            worker,
        })
    }

    pub(super) async fn finish(
        mut self,
        stop: &Notify,
        deadline: Instant,
    ) -> Result<Connection, Error> {
        let error = tokio::select! {
            biased;
            _ = stop.notified() => Error::Canceled,
            _ = sleep_until(deadline) => Error::Expired,
            result = &mut self.worker => return result.map_err(|_| Error::Unavailable)?,
        };
        let _ = self.cancel.send(());
        let _ = self.worker.await;
        Err(error)
    }
}

async fn run(
    home: &Home,
    proxy: &ChildProxy,
    offer: oneshot::Sender<Link>,
    receive: oneshot::Receiver<String>,
    stop: oneshot::Receiver<()>,
) -> Result<Connection, Error> {
    let mut child = proxy
        .apply(home.login())
        .spawn()
        .map_err(|_| Error::Unavailable)?;
    let result = tokio::select! {
        biased;
        _ = stop => Err(Error::Canceled),
        result = interact(&mut child, offer, receive) => result,
    };
    if let Err(error) = result {
        child.kill().await.map_err(|_| Error::Unavailable)?;
        return Err(error);
    }
    home.unified().await?.connection()
}

async fn interact(
    child: &mut Child,
    offer: oneshot::Sender<Link>,
    receive: oneshot::Receiver<String>,
) -> Result<(), Error> {
    let mut stdin = child.stdin.take().ok_or(Error::Unavailable)?;
    let mut stdout = child.stdout.take().ok_or(Error::Unavailable)?;
    let mut stderr = child.stderr.take().ok_or(Error::Unavailable)?;
    // Keep reading both pipes through exit. A verbose or faulty CLI on one
    // stream must never block the other stream or enter our diagnostics.
    let (links, mut read) = tokio::sync::mpsc::channel(1);
    let input = async {
        let link = timeout(Duration::from_secs(20), read.recv())
            .await
            .map_err(|_| Error::Timeout)?
            .ok_or(Error::Unavailable)?;
        offer.send(link).map_err(|_| Error::Canceled)?;
        let code = receive.await.map_err(|_| Error::Canceled)?;
        stdin
            .write_all(code.as_bytes())
            .await
            .map_err(|_| Error::Callback)?;
        drop(stdin);
        Ok::<_, Error>(())
    };
    let exit = async {
        tokio::select! {
            biased;
            result = input => { result?; }
            _ = child.wait() => return Err(Error::Refused),
        }
        child.wait().await.map_err(|_| Error::Unavailable)
    };
    let (status, (), ()) = tokio::try_join!(
        exit,
        scan(&mut stdout, links.clone()),
        scan(&mut stderr, links)
    )?;
    if !status.success() {
        return Err(Error::Refused);
    }
    Ok(())
}

async fn scan(
    pipe: &mut (impl AsyncRead + Unpin),
    links: tokio::sync::mpsc::Sender<Link>,
) -> Result<(), Error> {
    let mut bytes = [0; 4096];
    let mut word = Vec::new();
    let mut overlong = false;
    loop {
        let count = pipe
            .read(&mut bytes)
            .await
            .map_err(|_| Error::Unavailable)?;
        let end = (count == 0).then_some(b' ');
        for byte in bytes[..count].iter().copied().chain(end) {
            if byte.is_ascii_whitespace() || byte == 0x1b {
                if !overlong
                    && let Ok(text) = std::str::from_utf8(&word)
                    && let Some((_, suffix)) = text.split_once("https://")
                    && let Some(link) = Link::parse(&format!("https://{suffix}"))
                {
                    let _ = links.try_send(link);
                }
                word.clear();
                overlong = false;
            } else if word.len() == 16_384 {
                overlong = true;
            } else if !overlong {
                word.push(byte);
            }
        }
        if count == 0 {
            return Ok(());
        }
    }
}

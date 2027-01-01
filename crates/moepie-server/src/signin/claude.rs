//! Claude Code owns OAuth. The host owns cancellation, expiry, and the one
//! conditional commit. No grant or refresh is sent via an HTTP adapter.
use super::{
    Adapter, Challenge, Grant, Method, Network, Operation, Poll, child_proxy::ChildProxy, lock,
};
use moepie_core::{
    accounts::{
        SavedLogin,
        claude::{self, Cli, Link, SignIn},
    },
    logins::{Connection, Error, Naming, Secret},
    proc::Child,
};
use moepie_protocol::vendor;
use reqwest::Url;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    sync::{Notify, oneshot, watch},
    task::JoinHandle,
    time::{Instant, sleep, sleep_until, timeout},
};

mod host;
use moepie_core::accounts::{AccountKey, Library};

#[cfg(target_os = "macos")]
pub fn system_security() -> claude::Security {
    use nix::unistd::{Uid, User};

    let user = std::env::var_os("USER").map(|name| name.to_string_lossy().into_owned());
    keychain_security("/usr/bin/security".into(), user, || {
        User::from_uid(Uid::current())
            .ok()
            .flatten()
            .map(|user| user.name)
    })
    .with_script(std::path::Path::new("/usr/bin/osascript"))
}

#[cfg(target_os = "macos")]
fn keychain_security(
    program: std::path::PathBuf,
    user: Option<String>,
    system_user: impl FnOnce() -> Option<String>,
) -> claude::Security {
    let user = user.filter(|name| !name.is_empty()).or_else(system_user);
    claude::Security::new(program, user.as_deref().unwrap_or_default())
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_security.rs"]
mod security_tests;

pub(crate) struct Login {
    pub(crate) accounts: claude::Claude,
    cli: Cli,
    library: Arc<Library>,
}

impl Login {
    pub(crate) fn child_loopback(&self) -> bool {
        self.cli.loopback
    }

    pub(crate) fn gateway_host(&self) -> moepie_gateway::claude_bridge::NativeHost {
        #[cfg(target_os = "linux")]
        let memory = moepie_core::plugins::environment::memory_limit(std::path::Path::new("/"));
        #[cfg(not(target_os = "linux"))]
        let memory = None;
        moepie_gateway::claude_bridge::NativeHost::new(
            self.accounts.clone(),
            self.cli.clone(),
            memory,
        )
    }
}

pub(super) fn register(registry: &mut super::Registry, runtime: &crate::live::Runtime) {
    if let Some(login) = &runtime.claude {
        registry.register(claude::ID, login.clone(), None);
    }
}

impl Adapter for Login {
    fn prepare_activation(
        &self,
        root: &std::path::Path,
        target: &AccountKey,
    ) -> Result<Option<Box<dyn super::Activation>>, Error> {
        if root != self.cli.root || target.provider != claude::ID {
            return Err(Error::Conflict);
        }
        Ok(Some(Box::new(host::wait(
            self.accounts.prepare_activation(),
        )?)))
    }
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
                return Err(Error::Unavailable);
            }
            let proxy = ChildProxy::choose(
                &net.clients,
                &target()?,
                net.choice.as_deref(),
                self.cli.loopback,
            )
            .await?;
            let flow = External::start(self.cli.sign_in()?, proxy, net.launch.clone()).await?;
            Ok(Challenge::External(flow))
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
        claude::seat(row)
    }
    fn naming(&self) -> Option<Naming> {
        Some(claude::naming)
    }
}

/// A single F1 read. Pin the provider and resolve the saved account's
/// route only after the run has verified its owner and directory.
pub async fn read_usage(
    runtime: &crate::live::Runtime,
    key: &AccountKey,
    zone: &moepie_core::clock::TimeZone,
) -> Result<claude::Reading, claude::usage::UsageError> {
    read_pinned_usage(runtime, &runtime.pin(), key, zone).await
}

pub(crate) async fn read_pinned_usage(
    runtime: &crate::live::Runtime,
    frame: &crate::live::Frame,
    key: &AccountKey,
    zone: &moepie_core::clock::TimeZone,
) -> Result<claude::Reading, claude::usage::UsageError> {
    use claude::usage::UsageError::Invalid;
    let login = runtime.claude.as_ref().ok_or(Invalid)?;
    let generation = &frame.generation;
    if key.provider != claude::ID
        || !frame.skipped.is_empty()
        || !claude::eligible(&generation.providers)
        || generation
            .settings
            .provider_off_until
            .get(claude::ID)
            .is_some_and(|at| *at > runtime.clock.now())
    {
        return Err(Invalid);
    }
    let clients = &frame.connections.clients;
    let provider = generation.providers.get(claude::ID).ok_or(Invalid)?;
    login
        .accounts
        .read_usage(key, zone, |run| async move {
            let result = async {
                let route =
                    moepie_core::logins::proxy::Route::choose(provider, Some(run.user()), None)
                        .map_err(|_| Invalid)?;
                let proxy = ChildProxy::resolve(
                    clients,
                    &target().map_err(|_| Invalid)?,
                    &route,
                    login.cli.loopback,
                )
                .await
                .map_err(|_| Invalid)?;
                let result = login.cli.usage(&run, |cmd| proxy.apply(cmd)).await;
                proxy.close().await;
                result
            }
            .await;
            (run, result)
        })
        .await
}

fn target() -> Result<Url, Error> {
    Url::parse(&format!(
        "https://{}/cai/oauth/authorize",
        vendor::CLAUDE_AUTHORIZE
    ))
    .map_err(|_| Error::Unavailable)
}

pub(super) struct Paste {
    pub(super) link: Link,
    send: Mutex<Option<oneshot::Sender<String>>>,
}
impl Paste {
    pub(super) fn accept(&self, text: &str) -> Result<(), Error> {
        let line = self.link.paste(text)?;
        lock(&self.send)
            .take()
            .ok_or(Error::Callback)?
            .send(line)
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
        dir: SignIn,
        proxy: ChildProxy,
        launch: Option<watch::Receiver<bool>>,
    ) -> Result<Self, Error> {
        let (offer, link) = oneshot::channel();
        let (send, recv) = oneshot::channel();
        let (cancel, stop) = oneshot::channel();
        // Dropping the launch future closes stop as well, including shutdown
        // while waiting for the CLI to present a challenge.
        let worker = tokio::spawn(async move {
            let _launch = launch;
            let result = run_cli(&dir, &proxy, offer, recv, stop).await;
            proxy.close().await;
            let cleared = dir.clear().await;
            drop(dir);
            cleared?;
            result
        });
        let Ok(link) = link.await else {
            return Err(worker
                .await
                .ok()
                .and_then(Result::err)
                .unwrap_or(Error::Unavailable));
        };
        let paste = Arc::new(Paste {
            link,
            send: Mutex::new(Some(send)),
        });
        Ok(Self {
            paste,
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
            value = &mut self.worker => return value.map_err(|_| Error::Unavailable)?,
        };
        let _ = self.cancel.send(());
        let _ = self.worker.await;
        Err(error)
    }
}

async fn run_cli(
    dir: &SignIn,
    proxy: &ChildProxy,
    offer: oneshot::Sender<Link>,
    recv: oneshot::Receiver<String>,
    stop: oneshot::Receiver<()>,
) -> Result<Connection, Error> {
    let mut child = None;
    let login = async {
        let process = proxy
            .apply(dir.start())
            .spawn()
            .map_err(|_| Error::Unavailable)?;
        interact(dir, child.insert(process), offer, recv).await
    };
    let result = tokio::select! {
        biased;
        _ = stop => Err(Error::Canceled),
        result = login => result,
    };
    if let Err(error) = result {
        // The CLI can still write its private directory until the whole
        // process group exits. Dropping Child only starts termination.
        if let Some(mut child) = child {
            child.kill().await.map_err(|_| Error::Unavailable)?;
        }
        return Err(error);
    }
    // Once started, the bounded status command must finish before cleanup.
    dir.finish(|cmd| proxy.apply(cmd)).await
}

async fn interact(
    dir: &SignIn,
    child: &mut Child,
    offer: oneshot::Sender<Link>,
    mut recv: oneshot::Receiver<String>,
) -> Result<(), Error> {
    let mut stdin = child.stdin.take().ok_or(Error::Unavailable)?;
    let mut stdout = child.stdout.take().ok_or(Error::Unavailable)?;
    let mut stderr = child.stderr.take().ok_or(Error::Unavailable)?;
    let mut output = [LinkOutput::default(), LinkOutput::default()];
    let challenge = timeout(
        Duration::from_secs(30),
        read_link(dir, child, &mut stdout, &mut stderr, &mut output),
    )
    .await
    .unwrap_or(Err(Error::Timeout))
    .map_err(|error| link_failure(error, &output))?;
    offer.send(challenge).map_err(|_| Error::Canceled)?;
    let wait = async {
        tokio::select! {
            status = child.wait() => status,
            line = &mut recv => {
                stdin.write_all(line.map_err(|_| Error::Canceled)?.as_bytes()).await.map_err(|_| Error::Callback)?;
                drop(stdin);
                child.wait().await
            }
        }.map_err(|_| Error::Unavailable)
    };
    let status = tokio::select! {
        result = wait => result?,
        _ = drain(&mut stdout, &mut stderr) => return Err(Error::Unavailable),
    };
    if !status.success() {
        return Err(Error::Refused);
    }
    Ok(())
}

async fn drain(a: &mut (impl AsyncRead + Unpin), b: &mut (impl AsyncRead + Unpin)) {
    async fn discard(pipe: &mut (impl AsyncRead + Unpin)) {
        let _ = tokio::io::copy(pipe, &mut tokio::io::sink()).await;
    }
    tokio::join!(discard(a), discard(b));
    std::future::pending::<()>().await;
}

#[derive(Clone, Copy, Default)]
enum Escape {
    #[default]
    Text,
    Start,
    Csi,
    Osc,
    OscEnd,
}

#[derive(Default)]
struct LinkOutput {
    token: Vec<u8>,
    escape: Escape,
    short: bool,
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_links.rs"]
mod link_tests;

fn link_failure(error: Error, output: &[LinkOutput; 2]) -> Error {
    match error {
        Error::Refused | Error::Timeout if output.iter().any(LinkOutput::saw_short_link) => {
            Error::ClaudeShortLink
        }
        other => other,
    }
}

impl LinkOutput {
    // Diagnostic only. The CLI can still supply a verifiable link on either
    // pipe or via the browser helper, so keep the original wait and priority.
    fn saw_short_link(&self) -> bool {
        self.short
            || self
                .token
                .strip_prefix(vendor::CLAUDE_SHORT_LINK.as_bytes())
                .is_some_and(|value| {
                    !value.is_empty()
                        && value
                            .iter()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(b))
                })
    }

    fn read(&mut self, byte: Option<u8>) -> Result<Option<Link>, Error> {
        use Escape::*;
        if let Some(byte) = byte {
            let next = match (self.escape, byte) {
                (Text, 0x1b) => Start,
                (Text, byte) if !byte.is_ascii_whitespace() => {
                    if self.token.len() >= 16384 {
                        return Err(Error::Unavailable);
                    }
                    self.token.push(byte);
                    return Ok(None);
                }
                (Text, _) => return Ok(self.take_link()),
                (Start, b'[') => Csi,
                (Start, b']') => Osc,
                (Start, _) | (Csi, 0x40..=0x7e) | (Osc, 0x07) | (OscEnd, b'\\') => Text,
                (Csi, _) => Csi,
                (Osc | OscEnd, 0x1b) => OscEnd,
                (Osc | OscEnd, _) => Osc,
            };
            self.escape = next;
            return Ok(None);
        }
        Ok(self.take_link())
    }

    fn take_link(&mut self) -> Option<Link> {
        self.short = self.saw_short_link();
        let link = std::str::from_utf8(&self.token)
            .ok()
            .and_then(|token| Link::parse(token, false).ok());
        self.token.clear();
        link
    }
}

async fn read_link(
    dir: &SignIn,
    child: &mut Child,
    stdout: &mut (impl AsyncRead + Unpin + Send),
    stderr: &mut (impl AsyncRead + Unpin + Send),
    output: &mut [LinkOutput; 2],
) -> Result<Link, Error> {
    let mut printed: Option<Link> = None;
    let mut grace = Instant::now();
    let mut pipes: [&mut (dyn AsyncRead + Unpin + Send); 2] = [stdout, stderr];
    let mut open = [true, true];
    loop {
        if let Some(link) = dir.opened()? {
            if printed.as_ref().is_some_and(|p| !p.same_attempt(&link)) {
                return Err(Error::Callback);
            }
            return Ok(link);
        }
        if printed.is_some() && Instant::now() >= grace {
            return printed.ok_or(Error::Unavailable);
        }
        let [out, err] = &mut pipes;
        let (index, byte) = tokio::select! {
            // Read both pipes through EOF so an exit cannot hide a buffered URL.
            _ = child.wait(), if !open[0] && !open[1] && printed.is_none() => return Err(Error::Refused),
            _ = sleep(Duration::from_millis(50)) => continue,
            b = out.read_u8(), if open[0] => (0,b),
            b = err.read_u8(), if open[1] => (1,b),
        };
        open[index] = byte.is_ok();
        if let Some(link) = output[index].read(byte.ok())?
            && printed.is_none()
        {
            printed = Some(link);
            grace = Instant::now() + Duration::from_secs(3);
        }
    }
}

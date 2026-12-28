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
    sync::{Notify, oneshot},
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
            let flow = External::start(self.cli.sign_in()?, proxy).await?;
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
    use claude::usage::UsageError::Invalid;
    let login = runtime.claude.as_ref().ok_or(Invalid)?;
    let frame = runtime.pin();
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
    async fn start(dir: SignIn, proxy: ChildProxy) -> Result<Self, Error> {
        let (offer, link) = oneshot::channel();
        let (send, recv) = oneshot::channel();
        let (cancel, stop) = oneshot::channel();
        // Dropping the launch future closes stop as well, including shutdown
        // while waiting for the CLI to present a challenge.
        let worker = tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                _ = stop => Err(Error::Canceled),
                result = interact(&dir,&proxy,offer,recv) => result,
            };
            proxy.close().await;
            dir.clear().await?;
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

async fn interact(
    dir: &SignIn,
    proxy: &ChildProxy,
    offer: oneshot::Sender<Link>,
    mut recv: oneshot::Receiver<String>,
) -> Result<Connection, Error> {
    let mut child = proxy
        .apply(dir.start())
        .spawn()
        .map_err(|_| Error::Unavailable)?;
    let mut stdin = child.stdin.take().ok_or(Error::Unavailable)?;
    let mut stdout = child.stdout.take().ok_or(Error::Unavailable)?;
    let mut stderr = child.stderr.take().ok_or(Error::Unavailable)?;
    let challenge = timeout(
        Duration::from_secs(30),
        read_link(dir, &mut child, &mut stdout, &mut stderr),
    )
    .await
    .map_err(|_| Error::Timeout)??;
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
    dir.finish(|cmd| proxy.apply(cmd)).await
}

async fn drain(a: &mut (impl AsyncRead + Unpin), b: &mut (impl AsyncRead + Unpin)) {
    async fn discard(pipe: &mut (impl AsyncRead + Unpin)) {
        let _ = tokio::io::copy(pipe, &mut tokio::io::sink()).await;
    }
    tokio::join!(discard(a), discard(b));
    std::future::pending::<()>().await;
}

async fn read_link(
    dir: &SignIn,
    child: &mut Child,
    stdout: &mut (impl AsyncRead + Unpin + Send),
    stderr: &mut (impl AsyncRead + Unpin + Send),
) -> Result<Link, Error> {
    let mut printed: Option<Link> = None;
    let mut grace = Instant::now();
    let mut pipes: [&mut (dyn AsyncRead + Unpin + Send); 2] = [stdout, stderr];
    let mut lines = [Vec::new(), Vec::new()];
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
            _ = child.wait() => return Err(Error::Refused),
            _ = sleep(Duration::from_millis(50)) => continue,
            b = out.read_u8(), if open[0] => (0,b),
            b = err.read_u8(), if open[1] => (1,b),
        };
        let line = &mut lines[index];
        let Ok(b) = byte else {
            open[index] = false;
            continue;
        };
        if !b.is_ascii_whitespace() && b != 0x1b {
            if line.len() >= 16384 {
                return Err(Error::Unavailable);
            }
            line.push(b);
            continue;
        }
        if printed.is_none()
            && let Ok(s) = std::str::from_utf8(line)
            && let Ok(link) = Link::parse(s, false)
        {
            printed = Some(link);
            grace = Instant::now() + Duration::from_secs(3);
        }
        line.clear();
    }
}

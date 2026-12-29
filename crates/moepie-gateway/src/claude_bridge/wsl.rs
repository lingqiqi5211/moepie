//! One Windows WSL client per Claude run. The Linux CLI owns its children.
use super::launch::Workspace;
use companion::Companions;
use moepie_core::{
    fs_store::{self, Access},
    logins,
    proc::{CLAUDE_TOOL_CHANNEL_ENV, Child, Command as Tool, wsl_wire as wire},
};
use serde::de::DeserializeOwned;
use std::{
    fs::{self, File},
    io::{self, Read},
    net::{IpAddr, Ipv4Addr},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    process::ChildStderr,
    time::{Instant, sleep, timeout},
};

#[path = "wsl_companion.rs"]
mod companion;

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_wsl_guest.rs"]
mod tests;

const BOOTSTRAP: &str = include_str!("wsl_bootstrap.sh");
const WAIT: Duration = Duration::from_secs(8);
const GUEST_CLEANUP: Duration = Duration::from_secs(10);
const COMPANION_COPY: Duration = Duration::from_secs(25);
const FILE_LIMIT: u64 = 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Identity {
    distro: String,
    uid: u32,
    generation: wire::Generation,
    helper: HelperIdentity,
    program: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum HelperIdentity {
    GuestPath(String),
    Companion(String),
}

pub(super) struct Guest {
    child: Child,
    control: ChildStderr,
    nonce: String,
    identity: Identity,
    helper: String,
    owned: Option<Owned>,
    loopback: bool,
}

impl Guest {
    /// This lookup has no cache. A distro can exit in the short interval
    /// between the running list and the explicit Windows WSL invocation.
    pub(super) async fn discover(root: &Path, opener: &Path) -> io::Result<Option<Self>> {
        if !allowed(root) {
            return Ok(None);
        }
        let system = system_program()?;
        let mut names = list(&system, true).await?;
        names.retain(|name| wire::usable_distro(name));
        if names.is_empty() {
            return Ok(None);
        }
        let all = list(&system, false).await?;
        if !names.iter().all(|name| all.contains(name)) {
            return Err(invalid());
        }
        wire::prefer_default(&mut names, all.first().map(String::as_str));
        let opener = opener.to_owned();
        let companions = tokio::task::spawn_blocking(move || Companions::from_opener(&opener))
            .await
            .map_err(io::Error::other)?;
        let mut missing_helper = false;
        for name in names {
            if !list(&system, true).await?.contains(&name) {
                continue;
            }
            match Self::open(&system, name, &companions).await? {
                Ok(guest) => return Ok(Some(guest)),
                Err(wire::BootstrapMiss::NoClaude) => {}
                Err(wire::BootstrapMiss::NoHelper) => missing_helper = true,
            }
        }
        if missing_helper {
            Err(invalid())
        } else {
            Ok(None)
        }
    }

    async fn open(
        system: &Path,
        distro: String,
        companions: &Companions,
    ) -> io::Result<Result<Self, wire::BootstrapMiss>> {
        let nonce = logins::nonce().map_err(|_| invalid())?;
        let command = wsl(system)?
            .args([
                "--distribution",
                &distro,
                "--cd",
                "/",
                "--exec",
                "/usr/bin/env",
                "-i",
                "/bin/sh",
                "-c",
                BOOTSTRAP,
                "moepie-guest",
                &nonce,
                wire::VERSION,
            ])
            .args(companions.args());
        Self::connect(command, distro, nonce, companions).await
    }

    async fn connect(
        command: Tool,
        distro: String,
        nonce: String,
        companions: &Companions,
    ) -> io::Result<Result<Self, wire::BootstrapMiss>> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut control = child.stderr.take().ok_or_else(invalid)?;
        let length = timeout(WAIT, frame_size(&mut control))
            .await
            .map_err(|_| invalid())??;
        let Some(length) = length else {
            let code = timeout(WAIT, child.wait())
                .await
                .map_err(|_| invalid())??
                .code();
            return wire::BootstrapMiss::from_exit(code)
                .map(Err)
                .ok_or_else(invalid);
        };
        let (ready, helper) = if length == 0 {
            copy_companion(&mut child, &mut control, &nonce, companions).await?
        } else {
            let ready: wire::Ready = timeout(WAIT, frame(length, &mut control))
                .await
                .map_err(|_| invalid())??;
            let helper = HelperIdentity::GuestPath(ready.helper.clone());
            (ready, helper)
        };
        if ready.nonce != nonce
            || ready.version != wire::VERSION
            || ready.uid == 0
            || !matches!(ready.architecture.as_str(), "x86_64" | "aarch64")
            || !ready.generation.valid()
            || !guest_path(&ready.helper)
            || !guest_path(&ready.program)
        {
            return Err(invalid());
        }
        Ok(Ok(Self {
            child,
            control,
            nonce,
            helper: ready.helper,
            owned: None,
            loopback: false,
            identity: Identity {
                distro,
                uid: ready.uid,
                generation: ready.generation,
                helper,
                program: ready.program,
            },
        }))
    }

    pub(super) fn nonce(&self) -> &str {
        &self.nonce
    }

    pub(super) fn identity(&self) -> &Identity {
        &self.identity
    }

    pub(super) fn helper(&self) -> &Path {
        Path::new(&self.helper)
    }

    pub(super) fn program(&self) -> &Path {
        Path::new(&self.identity.program)
    }

    pub(super) async fn map(&mut self, work: &Workspace, config: &Path) -> io::Result<()> {
        let pin = fs_store::pin_directory_for_read(config)?;
        let proof = config
            .join(wire::LOCK_DIR)
            .join(wire::stopped_file(&self.nonce));
        let work_proof = work.real_path().join(wire::owner_file(&self.nonce));
        let files = Owned {
            nonce: self.nonce.clone(),
            proof,
            _pin: pin,
            work: work.real_path().to_owned(),
        };
        fs_store::write_atomic(&work_proof, self.nonce.as_bytes(), Access::Private)?;
        let locations = wire::Locations {
            work: dos_path(work.real_path())?,
            config: dos_path(config)?,
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let locate = wire::Locate {
            paths: locations,
            probe: wire::Loopback {
                port: listener.local_addr()?.port(),
                challenge: logins::nonce().map_err(|_| invalid())?,
            },
        };
        self.send(&locate).await?;
        let (mapped, reachable) =
            mapped_and_loopback(&mut self.control, listener, &locate.probe.challenge).await?;
        self.loopback = reachable;
        if !work.unchanged()
            || !guest_path(&mapped.guest.work)
            || !guest_path(&mapped.guest.config)
            || Path::new(&mapped.host.work).canonicalize()? != work.real_path()
            || Path::new(&mapped.host.config).canonicalize()? != config.canonicalize()?
        {
            return Err(invalid());
        }
        if !work.bind_guest(&self.identity, Path::new(&mapped.guest.work)) {
            return Err(invalid());
        }
        self.owned = Some(files);
        Ok(())
    }

    pub(super) fn preflight(&self, launch: &wire::Launch) -> Result<(), super::StartError> {
        for (name, value) in &launch.environment {
            if name == CLAUDE_TOOL_CHANNEL_ENV && !self.loopback {
                return Err(super::StartError::InteractiveUnavailable(
                    "Claude WSL cannot reach the private tool channel",
                ));
            }
            if matches!(
                name.as_str(),
                "HTTP_PROXY" | "HTTPS_PROXY" | "http_proxy" | "https_proxy"
            ) {
                let proxy = reqwest::Url::parse(value).map_err(|_| super::StartError::Proxy)?;
                let host = proxy
                    .host_str()
                    .ok_or(super::StartError::Proxy)?
                    .trim_matches(['[', ']']);
                let local = host.eq_ignore_ascii_case("localhost")
                    || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
                if local && !self.loopback {
                    return Err(super::StartError::Proxy);
                }
            }
        }
        Ok(())
    }

    pub(super) async fn start(&mut self, launch: &[u8]) -> io::Result<()> {
        self.send_bytes(launch).await
    }

    pub(super) fn child(&mut self) -> &mut Child {
        &mut self.child
    }

    pub(super) async fn stopped(&mut self, work: &Workspace) -> io::Result<()> {
        drop(self.child.stdin.take());
        let owned = self.owned.take().ok_or_else(invalid)?;
        // Do not kill the Windows WSL client as a substitute for guest cleanup.
        // Acknowledgement is tied to the private path and this run's nonce.
        let end = Instant::now() + GUEST_CLEANUP;
        while !owned.stopped() {
            if Instant::now() >= end {
                // The account's armed fence survives this client and the
                // host. A distro name or failed query cannot clear it.
                return Err(io::ErrorKind::TimedOut.into());
            }
            sleep(Duration::from_millis(25)).await;
        }
        work.guest_owns_workspace(false);
        match timeout(WAIT, self.child.wait()).await {
            Ok(status) => {
                status?;
            }
            Err(_) => {
                timeout(WAIT, self.child.kill())
                    .await
                    .map_err(|_| io::ErrorKind::TimedOut)??;
            }
        }
        Ok(())
    }

    async fn send(&mut self, value: &impl serde::Serialize) -> io::Result<()> {
        self.send_bytes(&wire::encode(value)?).await
    }

    async fn send_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        let stdin = self.child.stdin.as_mut().ok_or_else(invalid)?;
        timeout(WAIT, stdin.write_all(bytes))
            .await
            .map_err(|_| invalid())?
    }
}

struct Owned {
    nonce: String,
    proof: PathBuf,
    _pin: File,
    work: PathBuf,
}

impl Owned {
    fn stopped(&self) -> bool {
        plain(&self.proof)
            .and_then(|file| {
                let mut bytes = Vec::new();
                file.take(44).read_to_end(&mut bytes)?;
                Ok(bytes == self.nonce.as_bytes())
            })
            .unwrap_or(false)
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.work.join(wire::owner_file(&self.nonce)));
        if self.stopped() {
            let _ = fs::remove_dir_all(self.work.join(format!("guest-home-{}", self.nonce)));
            let _ = fs::remove_dir_all(self.work.join(format!("guest-tmp-{}", self.nonce)));
        }
    }
}

async fn mapped_and_loopback(
    control: &mut (impl AsyncRead + Unpin),
    listener: TcpListener,
    challenge: &str,
) -> io::Result<(wire::Mapped, bool)> {
    // The guest has already finished the probe when it sends this record.
    // A short valid connection can wait in the listener backlog throughout mapping.
    let mapped = timeout(WAIT, read::<wire::Mapped>(control))
        .await
        .map_err(|_| invalid())??
        .ok_or_else(invalid)?;
    let probe = timeout(Duration::from_millis(900), witnessed(listener, challenge)).await;
    Ok((mapped, matches!(probe, Ok(Ok(true)))))
}

async fn witnessed(listener: TcpListener, challenge: &str) -> io::Result<bool> {
    let (mut server, peer) = listener.accept().await?;
    let mut bytes = [0u8; 43];
    server.read_exact(&mut bytes).await?;
    Ok(peer.ip().is_loopback() && bytes == challenge.as_bytes())
}

async fn list(system: &Path, running: bool) -> io::Result<Vec<String>> {
    let mut command = wsl(system)?.arg("--list");
    if running {
        command = command.arg("--running");
    }
    let output = command.arg("--quiet").output(WAIT).await?;
    if !output.status.success() {
        return Err(invalid());
    }
    wire::distros(&output.stdout).ok_or_else(invalid)
}

fn system_program() -> io::Result<PathBuf> {
    Path::new(r"\\?\GLOBALROOT\SystemRoot\System32\wsl.exe").canonicalize()
}

fn wsl(system: &Path) -> io::Result<Tool> {
    let root = system.parent().and_then(Path::parent).ok_or_else(invalid)?;
    Ok(Tool::new(system)
        .env_clear()
        .current_dir(root)
        .env("SystemRoot", root)
        .env("WSL_UTF8", "1"))
}

fn allowed(root: &Path) -> bool {
    let path = root.join("settings.json");
    match plain(&path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(FILE_LIMIT + 1).read_to_end(&mut bytes).is_ok()
                && bytes.len() as u64 <= FILE_LIMIT
                && wire::settings_allow_wsl(&bytes)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        }
        _ => false,
    }
}

fn plain(path: &Path) -> io::Result<File> {
    let file = fs_store::pin_file_for_read(path)?;
    let meta = file.metadata()?;
    if meta.is_file() && meta.file_attributes() & 0x400 == 0 {
        Ok(file)
    } else {
        Err(invalid())
    }
}

fn dos_path(path: &Path) -> io::Result<String> {
    let path = path.canonicalize()?;
    let text = path.to_str().ok_or_else(invalid)?;
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    if matches!(text.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic())
        && !text.chars().any(char::is_control)
    {
        Ok(text.to_owned())
    } else {
        Err(invalid())
    }
}

fn guest_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.chars().any(char::is_control)
        && path[1..]
            .split('/')
            .all(|item| !matches!(item, "" | "." | ".."))
}

async fn copy_companion(
    child: &mut Child,
    control: &mut ChildStderr,
    nonce: &str,
    companions: &Companions,
) -> io::Result<(wire::Ready, HelperIdentity)> {
    let machine = timeout(WAIT, control.read_u8())
        .await
        .map_err(|_| invalid())??;
    let file = companions.get(machine).ok_or_else(invalid)?;
    let input = child.stdin.as_mut().ok_or_else(invalid)?;
    timeout(COMPANION_COPY, file.write(input))
        .await
        .map_err(|_| invalid())??;
    let ready: wire::Ready = timeout(WAIT, read(control))
        .await
        .map_err(|_| invalid())??
        .ok_or_else(invalid)?;
    let architecture = if machine == wire::COMPANION_AMD64 {
        "x86_64"
    } else {
        "aarch64"
    };
    if ready.helper != format!("{}/moepie", wire::snapshot_dir(nonce))
        || ready.architecture != architecture
    {
        return Err(invalid());
    }
    Ok((ready, HelperIdentity::Companion(file.digest().to_owned())))
}

async fn read<T: DeserializeOwned>(pipe: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<T>> {
    let Some(length) = frame_size(pipe).await? else {
        return Ok(None);
    };
    frame(length, pipe).await.map(Some)
}

async fn frame_size(pipe: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<usize>> {
    let mut size = [0; 4];
    if pipe.read(&mut size[..1]).await? == 0 {
        return Ok(None);
    }
    pipe.read_exact(&mut size[1..]).await?;
    Ok(Some(u32::from_le_bytes(size) as usize))
}

async fn frame<T: DeserializeOwned>(
    length: usize,
    pipe: &mut (impl AsyncRead + Unpin),
) -> io::Result<T> {
    if length == 0 || length > wire::MAX_RECORD {
        return Err(invalid());
    }
    let mut bytes = vec![0; length];
    pipe.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

//! Linux CLI entry for an isolated Windows Claude reply.
use super::{Command, wsl_supervisor::Supervisor, wsl_wire as wire};
use crate::fs_store::{Access, write_atomic};
use nix::{
    poll::{PollFd, PollFlags, poll},
    sys::wait::WaitStatus,
    unistd::getuid,
};
use std::{
    env,
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Write},
    os::fd::AsFd,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::signal::unix::{Signal, SignalKind, signal};

const RELAY_TICK: Duration = Duration::from_millis(15);
const RELAY_DRAIN: Duration = Duration::from_secs(2);
const RUN_LIMIT: Duration = Duration::from_secs(31 * 60);
const STOP_GRACE: Duration = Duration::from_millis(800);
const STOP_TRY: Duration = Duration::from_secs(5);

/// Handle the fixed action before reading settings or opening any services.
#[doc(hidden)]
pub fn entry(args: &[OsString]) -> Option<io::Result<u8>> {
    let (action, rest) = args.split_first()?;
    (action == wire::ACTION).then(|| {
        let [nonce, program] = rest else {
            return Err(invalid());
        };
        let nonce = nonce
            .to_str()
            .filter(|value| wire::valid_nonce(value))
            .ok_or_else(invalid)?;
        let program = path(Path::new(program))?;
        run(nonce, program)
    })
}

fn run(nonce: &str, program: PathBuf) -> io::Result<u8> {
    let uid = getuid().as_raw();
    if uid == 0 || !program.is_file() {
        return Err(invalid());
    }
    let signals = Signals::new()?;
    let mut control = io::stderr();
    let helper = env::current_exe()?.canonicalize()?;
    let helper = helper.to_str().ok_or_else(invalid)?;
    wire::write(
        &mut control,
        &wire::Ready {
            version: wire::VERSION.into(),
            nonce: nonce.into(),
            uid,
            architecture: env::consts::ARCH.into(),
            helper: helper.to_owned(),
        },
    )?;
    let locations: wire::Locations = wire::read(&mut io::stdin())?;
    let mapped = map(&signals.runtime, locations)?;
    let work = shared_path(&mapped.guest.work, wire::OWNER_FILE, nonce)?;
    let config = shared_path(
        &mapped.guest.config,
        &format!(".moepie-guest-{nonce}"),
        nonce,
    )?;
    wire::write(&mut control, &mapped)?;
    let code = execute(nonce, program, &work, &config, signals)?;
    wire::write(
        &mut control,
        &wire::Stopped {
            nonce: nonce.into(),
            code,
        },
    )?;
    Ok(code)
}

fn execute(
    nonce: &str,
    program: PathBuf,
    work: &Path,
    config: &Path,
    signals: Signals,
) -> io::Result<u8> {
    let mut reaper = Supervisor::enter()?;
    let prepared = wire::read(&mut io::stdin()).and_then(|launch| {
        let command = isolated_command(program, work, config, launch)?;
        if closed(&io::stdin())? {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        reaper.start(command)
    });
    let relay = prepared.and_then(Relays::start);
    let status = match &relay {
        Ok(relays) => supervise(&mut reaper, relays, signals),
        Err(_) => reap_tree(&mut reaper),
    }?;
    write_atomic(
        &work.join(wire::STOPPED_FILE),
        nonce.as_bytes(),
        Access::Private,
    )?;
    relay?.drain()?;
    Ok(exit_code(status))
}

fn map(runtime: &tokio::runtime::Runtime, host: wire::Locations) -> io::Result<wire::Mapped> {
    let translate = |value: &str| -> io::Result<(String, String)> {
        let bytes = value.as_bytes();
        if !matches!(bytes, [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
            || value.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        let guest = wslpath(runtime, "-au", value)?;
        let canonical = path(Path::new(&guest))?;
        if !canonical.is_dir() {
            return Err(invalid());
        }
        let inverse = wslpath(runtime, "-aw", &guest)?;
        Ok((guest, inverse))
    };
    let (work, inverse_work) = translate(&host.work)?;
    let (config, inverse_config) = translate(&host.config)?;
    Ok(wire::Mapped {
        guest: wire::Locations { work, config },
        host: wire::Locations {
            work: inverse_work,
            config: inverse_config,
        },
    })
}

fn wslpath(runtime: &tokio::runtime::Runtime, direction: &str, value: &str) -> io::Result<String> {
    let output = runtime.block_on(
        Command::new("/usr/bin/wslpath")
            .env_clear()
            .args([direction, value])
            .output(Duration::from_secs(3)),
    )?;
    let value = str::from_utf8(&output.stdout)
        .map_err(|_| invalid())?
        .trim_end_matches(['\n', '\r']);
    if !output.status.success() || value.is_empty() || value.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(value.to_owned())
}

fn isolated_command(
    program: PathBuf,
    work: &Path,
    config: &Path,
    launch: wire::Launch,
) -> io::Result<Command> {
    let (home, temp) = (work.join("guest-home"), work.join("guest-tmp"));
    for path in [&home, &temp] {
        fs::create_dir(path)?;
    }
    let command = if launch.interactive {
        Command::with_terminal(&env::current_exe()?, program)
    } else {
        Command::new(program)
    };
    let mut command = command
        .env_clear()
        .current_dir(work)
        .args(launch.arguments)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("XDG_CACHE_HOME", &home)
        .env("XDG_DATA_HOME", &home)
        .env("XDG_STATE_HOME", &home)
        .env("TMPDIR", temp)
        .env("CLAUDE_CONFIG_DIR", config)
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("LANG", "C.UTF-8");
    if launch.interactive {
        command = command.env("TERM", "xterm-256color");
    }
    for (key, value) in launch.environment {
        if !allowed(&key) {
            return Err(invalid());
        }
        command = command.env(key, value);
    }
    Ok(command)
}

fn allowed(key: &str) -> bool {
    matches!(
        key,
        "ENABLE_CLAUDEAI_MCP_SERVERS"
            | "CLAUDE_CODE_DISABLE_AUTO_MEMORY"
            | "DISABLE_TELEMETRY"
            | "DISABLE_ERROR_REPORTING"
            | "DISABLE_AUTOUPDATER"
            | "CLAUDE_CODE_OAUTH_TOKEN"
            | "HTTP_PROXY"
            | "HTTPS_PROXY"
            | "http_proxy"
            | "https_proxy"
            | "NO_PROXY"
            | super::CLAUDE_TOOL_CHANNEL_ENV
    )
}

fn path(path: &Path) -> io::Result<PathBuf> {
    if !path.is_absolute() || path.canonicalize()? != path {
        return Err(invalid());
    }
    Ok(path.to_owned())
}

fn shared_path(value: &str, check: &str, nonce: &str) -> io::Result<PathBuf> {
    let directory = path(Path::new(value))?;
    if !directory.is_dir() {
        return Err(invalid());
    }
    let proof = path(&directory.join(check))?;
    if !fs::symlink_metadata(&proof)?.is_file() {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    File::open(proof)?.take(44).read_to_end(&mut bytes)?;
    if bytes != nonce.as_bytes() {
        return Err(invalid());
    }
    Ok(directory)
}

struct Signals {
    runtime: tokio::runtime::Runtime,
    hangup: Signal,
    terminate: Signal,
    interrupt: Signal,
}

impl Signals {
    fn new() -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (hangup, terminate, interrupt) = {
            let _in_runtime = runtime.enter();
            (
                signal(SignalKind::hangup())?,
                signal(SignalKind::terminate())?,
                signal(SignalKind::interrupt())?,
            )
        };
        Ok(Self {
            runtime,
            hangup,
            terminate,
            interrupt,
        })
    }

    fn tick(&mut self) -> bool {
        self.runtime.block_on(async {
            tokio::select! {
                _ = self.hangup.recv() => false,
                _ = self.terminate.recv() => false,
                _ = self.interrupt.recv() => false,
                _ = tokio::time::sleep(RELAY_TICK) => true,
            }
        })
    }
}

fn supervise(
    reaper: &mut Supervisor,
    relays: &Relays,
    mut signals: Signals,
) -> io::Result<Option<WaitStatus>> {
    let end = Instant::now() + RUN_LIMIT;
    let stdin = io::stdin();
    while !relays.closed.load(Ordering::Acquire) && Instant::now() < end {
        if closed(&stdin).unwrap_or(true) || reaper.exited().unwrap_or(true) || !signals.tick() {
            break;
        }
    }
    reap_tree(reaper)
}

fn closed(input: &impl AsFd) -> io::Result<bool> {
    let mut fd = [PollFd::new(input.as_fd(), PollFlags::empty())];
    match poll(&mut fd, 0_u8) {
        Ok(_) => Ok(fd[0]
            .revents()
            .unwrap_or_else(PollFlags::empty)
            .intersects(PollFlags::POLLHUP | PollFlags::POLLERR | PollFlags::POLLNVAL)),
        Err(nix::errno::Errno::EINTR) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn reap_tree(reaper: &mut Supervisor) -> io::Result<Option<WaitStatus>> {
    match reaper.stop(STOP_GRACE, STOP_TRY) {
        Ok(status) => Ok(status),
        Err(error) if error.kind() == io::ErrorKind::TimedOut => loop {
            // A task in uninterruptible I/O can outlive SIGKILL. Keep the
            // supervisor and ownership intact until the kernel can reap it.
            if let Ok(status) = reaper.stop(Duration::ZERO, STOP_TRY) {
                return Ok(status);
            }
            thread::sleep(RELAY_TICK);
        },
        Err(error) => Err(error),
    }
}

struct Relays {
    closed: Arc<AtomicBool>,
    outgoing: mpsc::Receiver<io::Result<()>>,
}

impl Relays {
    fn start(pipes: super::wsl_supervisor::Pipes) -> io::Result<Self> {
        let closed = Arc::new(AtomicBool::new(false));
        let owner = closed.clone();
        thread::Builder::new().spawn(move || {
            let mut stdin = io::stdin().lock();
            if io::copy(&mut stdin, &mut { pipes.input }).is_ok() {
                owner.store(true, Ordering::Release);
            }
        })?;
        let (done, outgoing) = mpsc::sync_channel(1);
        let owner = closed.clone();
        thread::Builder::new().spawn(move || {
            let result = outgoing_bytes(&mut { pipes.output }, &mut io::stdout().lock());
            if result.is_err() {
                owner.store(true, Ordering::Release);
            }
            let _ = done.send(result);
        })?;
        Ok(Self { closed, outgoing })
    }

    fn drain(self) -> io::Result<()> {
        self.outgoing
            .recv_timeout(RELAY_DRAIN)
            .map_err(|_| io::ErrorKind::TimedOut)??;
        Ok(())
    }
}

fn outgoing_bytes(input: &mut impl Read, output: &mut impl Write) -> io::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        let count = match input.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            return Ok(());
        }
        output.write_all(&buffer[..count])?;
        output.flush()?;
    }
}

fn exit_code(status: Option<WaitStatus>) -> u8 {
    match status {
        Some(WaitStatus::Exited(_, status)) => u8::try_from(status).unwrap_or(1),
        Some(WaitStatus::Signaled(_, signal, _)) => 128 + signal as u8,
        _ => 1,
    }
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

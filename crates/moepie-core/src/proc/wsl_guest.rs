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
    io::{self, BufRead, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    os::{fd::AsFd, unix::fs::MetadataExt},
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

#[path = "wsl_snapshot.rs"]
mod snapshot;
use snapshot::Snapshot;

const RELAY_TICK: Duration = Duration::from_millis(15);
const RELAY_DRAIN: Duration = Duration::from_secs(2);
const PIPE_END: Duration = Duration::from_millis(200);
const RUN_LIMIT: Duration = Duration::from_secs(31 * 60);
const STOP_GRACE: Duration = Duration::from_secs(5);
const STOP_LIMIT: Duration = Duration::from_secs(7);

/// Handle the fixed action before reading settings or opening any services.
#[doc(hidden)]
pub fn entry(args: &[OsString]) -> Option<io::Result<u8>> {
    let (action, rest) = args.split_first()?;
    (action == wire::ACTION).then(|| {
        let (nonce, program, private) = match rest {
            [nonce, program] => (nonce, program, false),
            [nonce, program, mode] if mode == "--private-snapshot" => (nonce, program, true),
            _ => return Err(invalid()),
        };
        let nonce = nonce
            .to_str()
            .filter(|value| wire::valid_nonce(value))
            .ok_or_else(invalid)?;
        let snapshot = private.then(|| Snapshot::claim(nonce)).transpose()?;
        let program = path(Path::new(program))?;
        run(nonce, program, snapshot)
    })
}

fn run(nonce: &str, program: PathBuf, mut snapshot: Option<Snapshot>) -> io::Result<u8> {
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
            // Keep the same capability string in the ELF image for the
            // read-only bootstrap check before this binary is executed.
            version: std::hint::black_box(wire::VERSION).into(),
            nonce: nonce.into(),
            uid,
            architecture: env::consts::ARCH.into(),
            generation: generation()?,
            helper: helper.to_owned(),
            program: program.to_str().ok_or_else(invalid)?.to_owned(),
        },
    )?;
    let locate: wire::Locate = wire::read(&mut io::stdin())?;
    let mapped = map(&signals.runtime, locate.paths)?;
    let work = shared_path(&mapped.guest.work, &wire::owner_file(nonce), nonce)?;
    let config = path(Path::new(&mapped.guest.config))?;
    fence(&config, nonce)?;
    probe(locate.probe);
    wire::write(&mut control, &mapped)?;
    let code = execute(nonce, program, (&work, &config), signals, snapshot.as_mut())?;
    wire::write(
        &mut control,
        &wire::Stopped {
            nonce: nonce.into(),
            code,
        },
    )?;
    Ok(code)
}

fn generation() -> io::Result<wire::Generation> {
    let generation = wire::Generation {
        boot_id: fs::read_to_string("/proc/sys/kernel/random/boot_id")?
            .trim_end()
            .to_owned(),
        pid_namespace: fs::metadata("/proc/self/ns/pid")?.ino(),
    };
    generation.valid().then_some(generation).ok_or_else(invalid)
}

fn execute(
    nonce: &str,
    program: PathBuf,
    directories: (&Path, &Path),
    signals: Signals,
    mut snapshot: Option<&mut Snapshot>,
) -> io::Result<u8> {
    let (work, config) = directories;
    let mut reaper = Supervisor::enter()?;
    let prepared = wire::read::<wire::Launch>(&mut io::stdin()).and_then(|launch| {
        if !fence(config, nonce)?.armed {
            return Err(invalid());
        }
        let input = if launch.interactive {
            Input::Terminal
        } else {
            Input::Print {
                tools: launch
                    .environment
                    .iter()
                    .any(|(name, _)| name == super::CLAUDE_TOOL_CHANNEL_ENV),
            }
        };
        let command = isolated_command(nonce, program, work, config, launch)?;
        if closed(&io::stdin())? {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if let Some(snapshot) = snapshot.as_mut() {
            snapshot.starting();
        }
        Ok((reaper.start(command)?, input))
    });
    let relay = prepared.and_then(|(pipes, input)| Relays::start(pipes, input));
    let status = match &relay {
        Ok(relays) => supervise(&mut reaper, relays, signals),
        Err(_) => reap_tree(&mut reaper),
    }?;
    if let Some(snapshot) = snapshot {
        snapshot.reaped();
    }
    if fence(config, nonce)?.armed {
        write_atomic(
            &config.join(wire::LOCK_DIR).join(wire::stopped_file(nonce)),
            nonce.as_bytes(),
            Access::Private,
        )?;
    }
    relay?.drain()?;
    Ok(exit_code(status))
}

fn probe(probe: wire::Loopback) {
    if probe.port < 1024
        || matches!(probe.port, 3425 | 3430)
        || !wire::valid_nonce(&probe.challenge)
    {
        return;
    }
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, probe.port));
    let wait = Duration::from_millis(300);
    if let Ok(mut stream) = TcpStream::connect_timeout(&address, wait) {
        let _ = stream.set_write_timeout(Some(wait));
        let _ = stream.write_all(probe.challenge.as_bytes());
    }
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
    nonce: &str,
    program: PathBuf,
    work: &Path,
    config: &Path,
    launch: wire::Launch,
) -> io::Result<Command> {
    let home = work.join(format!("guest-home-{nonce}"));
    let temp = work.join(format!("guest-tmp-{nonce}"));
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
        if !wire::guest_env(&key) {
            return Err(invalid());
        }
        command = command.env(key, value);
    }
    Ok(command)
}

fn path(path: &Path) -> io::Result<PathBuf> {
    if !path.is_absolute() || path.canonicalize()? != path {
        return Err(invalid());
    }
    Ok(path.to_owned())
}

fn fence(config: &Path, nonce: &str) -> io::Result<wire::Fence> {
    let lock_dir = path(&config.join(wire::LOCK_DIR))?;
    let name = path(&lock_dir.join(wire::FENCE_FILE))?;
    if !fs::symlink_metadata(&name)?.is_file() {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    File::open(name)?.take(257).read_to_end(&mut bytes)?;
    let fence: wire::Fence = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if bytes.len() > 256 || fence.nonce != nonce {
        return Err(invalid());
    }
    Ok(fence)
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
    while Instant::now() < end {
        if reaper.exited().unwrap_or(true) || !signals.tick() {
            break;
        }
        if relays.closed.load(Ordering::Acquire) || closed(&stdin).unwrap_or(true) {
            // Print may end normally after seeing its stdin close. Keep a
            // brief grace before signaling, including while relays drain.
            let drain_by = Instant::now() + PIPE_END;
            while Instant::now() < drain_by && !reaper.exited().unwrap_or(true) {
                thread::sleep(RELAY_TICK);
            }
            break;
        }
    }
    reap_tree(reaper)
}

fn closed(input: &impl AsFd) -> io::Result<bool> {
    // A socket can reach EOF on the host's write side while the reverse
    // direction stays open. Request only that event. Linux also reports
    // HUP, ERR and NVAL unconditionally. nix 0.32 cannot decode RDHUP in
    // revents(), so use the count for this single descriptor.
    let events = PollFlags::from_bits_retain(libc::POLLRDHUP);
    let mut fd = [PollFd::new(input.as_fd(), events)];
    match poll(&mut fd, 0_u8) {
        Ok(count) => Ok(count != 0),
        Err(nix::errno::Errno::EINTR) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn reap_tree(reaper: &mut Supervisor) -> io::Result<Option<WaitStatus>> {
    // Uninterruptible kernel I/O may outlast SIGKILL. Propagate the failure
    // without writing a receipt, leaving the account fence in place.
    reaper.stop(STOP_GRACE, STOP_LIMIT)
}

enum Input {
    Terminal,
    Print { tools: bool },
}

struct Relays {
    closed: Arc<AtomicBool>,
    outgoing: mpsc::Receiver<io::Result<()>>,
}

impl Relays {
    fn start(pipes: super::wsl_supervisor::Pipes, mode: Input) -> io::Result<Self> {
        let closed = Arc::new(AtomicBool::new(false));
        let owner = closed.clone();
        thread::Builder::new().spawn(move || {
            relay_input(&mut io::stdin().lock(), pipes.input, mode, &owner);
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

fn relay_input(source: &mut impl BufRead, mut target: impl Write, mode: Input, owner: &AtomicBool) {
    match mode {
        Input::Terminal => {
            if io::copy(source, &mut target).is_err() {
                return;
            }
        }
        Input::Print { tools } => {
            let sent = print_input(source, &mut target, tools);
            // Claude needs EOF to finish. The host keeps its own pipe open
            // until exit or cancellation. No further input is valid here.
            drop(target);
            if sent.is_ok() {
                let _ = source.read_exact(&mut [0]);
            }
        }
    }
    owner.store(true, Ordering::Release);
}

fn print_input(source: &mut impl BufRead, target: &mut impl Write, tools: bool) -> io::Result<()> {
    one_line(source, target)?;
    if tools {
        if source.fill_buf()?.first() == Some(&b'{') {
            print_correction(source, target)?;
        }
        let mut control = [0];
        source.read_exact(&mut control)?;
        if control != [wire::PRINT_FINISHED] {
            return Err(invalid());
        }
    }
    Ok(())
}

fn print_correction(source: &mut impl BufRead, target: &mut impl Write) -> io::Result<()> {
    let mut line = Vec::new();
    source
        .take((wire::MAX_PRINT_CORRECTION + 1) as u64)
        .read_until(b'\n', &mut line)?;
    if line.len() > wire::MAX_PRINT_CORRECTION {
        return Err(invalid());
    }
    if !line.ends_with(b"\n") {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let record: serde_json::Value = serde_json::from_slice(&line).map_err(|_| invalid())?;
    if record["type"] != "user" || record["message"]["role"] != "user" {
        return Err(invalid());
    }
    target.write_all(&line)
}

fn one_line(source: &mut impl BufRead, target: &mut impl Write) -> io::Result<()> {
    loop {
        let bytes = source.fill_buf()?;
        if bytes.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let newline = bytes.iter().position(|&byte| byte == b'\n');
        let count = newline.map_or(bytes.len(), |position| position + 1);
        target.write_all(&bytes[..count])?;
        source.consume(count);
        if newline.is_some() {
            return Ok(());
        }
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/wsl_guest.rs"]
mod tests;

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

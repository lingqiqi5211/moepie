//! Process ownership inside a dedicated Linux guest helper. The Windows WSL
//! client and the CLI's original process group can both end before this tree.

use super::Command;
use nix::{
    errno::Errno,
    sys::{
        prctl::set_child_subreaper,
        signal::{Signal, kill},
        wait::{WaitPidFlag, WaitStatus, waitpid},
    },
    unistd::Pid,
};
use process_wrap::std::{CommandWrap, ProcessSession};
use std::{
    collections::HashSet,
    fs, io,
    process::{ChildStdin, ChildStdout, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(10);
const DROP_LIMIT: Duration = Duration::from_secs(2);
const REAPS_PER_POLL: usize = 256;
static ENTERED: AtomicBool = AtomicBool::new(false);

pub struct Pipes {
    pub input: ChildStdin,
    pub output: ChildStdout,
}

/// Use once in a dedicated helper, before it has started any children. Only
/// this owner waits on the children. The helper must exit after ownership ends.
#[must_use]
pub struct Supervisor {
    leader: Option<Pid>,
    status: Option<WaitStatus>,
    stopped: bool,
}

impl Supervisor {
    pub fn enter() -> io::Result<Self> {
        if ENTERED.swap(true, Ordering::AcqRel) || wait(None)? != Wait::Empty {
            return Err(io::Error::other(
                "guest supervision requires an empty helper",
            ));
        }
        set_child_subreaper(true)?;
        Ok(Self {
            leader: None,
            status: None,
            stopped: false,
        })
    }

    pub fn start(&mut self, command: Command) -> io::Result<Pipes> {
        if self.stopped || self.leader.is_some() {
            return Err(io::Error::other("guest helper already used"));
        }
        let mut command = CommandWrap::from(command.0.into_std());
        command
            .wrap(ProcessSession)
            .command_mut()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn()?;
        self.leader = Some(Pid::from_raw(child.id() as i32));
        // std::process::Child does not wait on drop. Reap all children through
        // this supervisor, including those the kernel reparents to it.
        Ok(Pipes {
            input: child.stdin().take().ok_or(io::ErrorKind::BrokenPipe)?,
            output: child.stdout().take().ok_or(io::ErrorKind::BrokenPipe)?,
        })
    }

    pub fn exited(&mut self) -> io::Result<bool> {
        self.reap()?;
        Ok(self.status.is_some())
    }

    /// Return only after the kernel reports no remaining children. Expiration
    /// is an error and must not be acknowledged as successful guest cleanup.
    pub fn stop(&mut self, grace: Duration, limit: Duration) -> io::Result<Option<WaitStatus>> {
        if self.stopped {
            return Ok(self.status);
        }
        let now = Instant::now();
        let force_at = now + grace.min(limit);
        let deadline = now + limit;
        let mut told = HashSet::new();
        while !self.reap()? {
            let now = Instant::now();
            if now >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.signal_children(now >= force_at, &mut told)?;
            thread::sleep(POLL.min(deadline.saturating_duration_since(now)));
        }
        self.stopped = true;
        Ok(self.status)
    }

    fn reap(&mut self) -> io::Result<bool> {
        for _ in 0..REAPS_PER_POLL {
            match wait(None)? {
                Wait::Empty => return Ok(true),
                Wait::Live => return Ok(false),
                Wait::Exited(status) => self.observe(status),
            }
        }
        Ok(false)
    }

    fn observe(&mut self, status: WaitStatus) {
        if status.pid() == self.leader {
            self.status = Some(status);
        }
    }

    fn signal_children(&mut self, force: bool, told: &mut HashSet<Pid>) -> io::Result<()> {
        for pid in children()? {
            match wait(Some(pid))? {
                Wait::Live if force || told.insert(pid) => {
                    // This process is still our waitable child. Its PID
                    // cannot be recycled until this supervisor reaps it.
                    let signal = if force {
                        Signal::SIGKILL
                    } else {
                        Signal::SIGTERM
                    };
                    let target = if Some(pid) == self.leader {
                        Pid::from_raw(-pid.as_raw())
                    } else {
                        pid
                    };
                    match kill(target, signal) {
                        Ok(()) | Err(Errno::ESRCH) => {}
                        Err(error) => return Err(error.into()),
                    }
                }
                Wait::Exited(status) => self.observe(status),
                Wait::Empty | Wait::Live => {}
            }
        }
        Ok(())
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        if !self.stopped {
            let _ = self.stop(Duration::ZERO, DROP_LIMIT);
        }
    }
}

#[derive(PartialEq)]
enum Wait {
    Live,
    Empty,
    Exited(WaitStatus),
}

fn wait(pid: Option<Pid>) -> io::Result<Wait> {
    loop {
        match waitpid(pid, Some(WaitPidFlag::WNOHANG)) {
            Ok(WaitStatus::StillAlive) => return Ok(Wait::Live),
            Ok(status @ (WaitStatus::Exited(..) | WaitStatus::Signaled(..))) => {
                return Ok(Wait::Exited(status));
            }
            Ok(_) => {}
            Err(Errno::ECHILD) => return Ok(Wait::Empty),
            Err(Errno::EINTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/wsl_supervisor.rs"]
mod tests;

fn children() -> io::Result<Vec<Pid>> {
    let mut result = Vec::new();
    for task in fs::read_dir("/proc/self/task")? {
        let file = task?.path().join("children");
        let text = match fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for pid in text.split_ascii_whitespace() {
            let raw = pid.parse::<i32>().map_err(|_| io::ErrorKind::InvalidData)?;
            if raw <= 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            result.push(Pid::from_raw(raw));
        }
    }
    Ok(result)
}

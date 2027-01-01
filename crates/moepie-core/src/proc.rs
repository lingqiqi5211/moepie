//! The only place that starts processes (R-IO-07).
//!
//! A command runs in a group of its own: a session on Unix, a job on Windows.
//! When it ends, is stopped, or its [`Child`] is dropped, everything it started
//! ends with it. Commands have no terminal by default and no window on Windows.

mod terminal;
pub use terminal::terminal_child;

#[cfg(windows)]
pub use moepie_win_acl::restrict_dll_search;

#[cfg(target_os = "linux")]
#[doc(hidden)]
pub mod wsl_supervisor;

#[doc(hidden)]
pub mod wsl_wire;

#[cfg(target_os = "linux")]
#[doc(hidden)]
pub use wsl_guest::entry as claude_wsl_child;

#[cfg(target_os = "linux")]
mod wsl_guest;

/// Pass the current Claude tool capability through the native terminal adapter.
#[doc(hidden)]
pub const CLAUDE_TOOL_CHANNEL_ENV: &str = "MOEPIE_CLAUDE_TOOL_CHANNEL";

use std::{
    ffi::OsStr,
    io::{self, ErrorKind},
    path::Path,
    process::{ExitStatus, Output, Stdio},
    time::Duration,
};

use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{ChildStderr, ChildStdin, ChildStdout},
    time::timeout,
};

/// Fixed scripts only. exec resets caught dispositions and retains the PID.
/// The caller has already closed the ledger and dropped the directory lease.
#[cfg(unix)]
pub fn resend_signal(code: u8) -> io::Error {
    use std::os::unix::process::CommandExt;
    // A PID namespace's init can survive a signal with default disposition.
    let script = match code {
        129 => "kill -HUP $$; exit 129",
        130 => "kill -INT $$; exit 130",
        143 => "kill -TERM $$; exit 143",
        _ => return ErrorKind::InvalidInput.into(),
    };
    std::process::Command::new("/bin/sh")
        .env_clear()
        .args(["-c", script])
        .exec()
}

#[cfg(unix)]
pub fn signal_ignored(number: u8) -> bool {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
            return false;
        };
        status
            .lines()
            .find_map(|line| line.strip_prefix("SigIgn:"))
            .and_then(|hex| u64::from_str_radix(hex.trim(), 16).ok())
            .is_some_and(|bits| matches!(number, 1 | 2 | 15) && bits & (1 << (number - 1)) != 0)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let script = match number {
            1 => "kill -HUP $$; echo kept",
            2 => "kill -INT $$; echo kept",
            15 => "kill -TERM $$; echo kept",
            _ => return false,
        };
        std::process::Command::new("/bin/sh")
            .env_clear()
            .args(["-c", script])
            .output()
            .is_ok_and(|out| out.status.success() && out.stdout == b"kept\n")
    }
}

/// How long the rest of a killed group may take to be gone.
const SWEEP: Duration = Duration::from_secs(10);

/// A command to run. It reads nothing and its output goes nowhere unless a
/// stream is set: the desktop app has no console to share with it.
#[derive(Debug)]
pub struct Command(tokio::process::Command);

impl Command {
    pub fn new(program: impl AsRef<OsStr>) -> Self {
        let mut command = tokio::process::Command::new(program);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        Self(command)
    }

    /// Wrap a program in a pseudo-terminal after the helper enters its process group.
    /// Arguments, the working directory and environment are set on the returned command.
    pub fn with_terminal(helper: &Path, program: impl AsRef<OsStr>) -> Self {
        Self::new(helper)
            .arg(terminal::ACTION)
            .arg(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
    }

    pub fn arg(mut self, arg: impl AsRef<OsStr>) -> Self {
        self.0.arg(arg);
        self
    }

    pub fn args(mut self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Self {
        self.0.args(args);
        self
    }

    pub fn env(mut self, name: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> Self {
        self.0.env(name, value);
        self
    }

    pub fn env_remove(mut self, name: impl AsRef<OsStr>) -> Self {
        self.0.env_remove(name);
        self
    }

    /// Starts it with none of moepie's own environment.
    pub fn env_clear(mut self) -> Self {
        self.0.env_clear();
        self
    }

    pub fn current_dir(mut self, dir: impl AsRef<Path>) -> Self {
        self.0.current_dir(dir);
        self
    }

    pub fn stdin(mut self, stream: impl Into<Stdio>) -> Self {
        self.0.stdin(stream);
        self
    }

    pub fn stdout(mut self, stream: impl Into<Stdio>) -> Self {
        self.0.stdout(stream);
        self
    }

    pub fn stderr(mut self, stream: impl Into<Stdio>) -> Self {
        self.0.stderr(stream);
        self
    }

    /// Extract only the internally constructed CLI arguments and allowed
    /// guest environment. Windows paths and the selected program travel via
    /// the separately verified launch binding.
    #[cfg(windows)]
    #[doc(hidden)]
    pub fn guest_launch(&self, interactive: bool) -> io::Result<wsl_wire::Launch> {
        let utf8 = |value: &OsStr| {
            value
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| io::Error::from(ErrorKind::InvalidData))
        };
        let command = self.0.as_std();
        let arguments = command.get_args().map(utf8).collect::<io::Result<_>>()?;
        let environment = command
            .get_envs()
            .filter_map(|(key, value)| {
                let key = key.to_str().filter(|key| wsl_wire::guest_env(key))?;
                Some(utf8(value?).map(|value| (key.to_owned(), value)))
            })
            .collect::<io::Result<_>>()?;
        Ok(wsl_wire::Launch {
            interactive,
            arguments,
            environment,
        })
    }

    /// Login handoff only. The gateway must outlive the short-lived Run launcher,
    /// so it cannot be put in the launcher's kill-on-close job.
    #[cfg(windows)]
    pub fn launch_at_login(self) -> io::Result<()> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        self.0
            .into_std()
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(drop)
    }

    /// Starts it. Needs a tokio runtime.
    pub fn spawn(self) -> io::Result<Child> {
        let mut command = CommandWrap::from(self.0);
        command.wrap(KillOnDrop);
        #[cfg(unix)]
        command.wrap(process_wrap::tokio::ProcessSession);
        #[cfg(windows)]
        {
            use process_wrap::tokio::{CreationFlags, JobObject};
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command
                .wrap(CreationFlags(CREATE_NO_WINDOW))
                .wrap(JobObject);
        }
        let mut group = command.spawn()?;
        Ok(Child {
            stdin: group.stdin().take(),
            stdout: group.stdout().take(),
            stderr: group.stderr().take(),
            group,
            ended: None,
        })
    }

    /// Runs it to its end and gives what it printed. After `limit` it is killed
    /// and the error is `TimedOut`.
    pub async fn output(self, limit: Duration) -> io::Result<Output> {
        let mut child = self.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let run = async {
            // Waiting also ends what the command left running, which would hold
            // the pipes open past its own end.
            let (status, stdout, stderr) =
                tokio::try_join!(child.wait(), read_all(stdout), read_all(stderr))?;
            Ok(Output {
                status,
                stdout,
                stderr,
            })
        };
        match timeout(limit, run).await {
            Ok(Ok(output)) => Ok(output),
            Ok(Err(error)) => {
                // try_join! cancels the wait if either pipe fails first.
                child.kill().await?;
                Err(error)
            }
            Err(_) => {
                child.kill().await?;
                Err(ErrorKind::TimedOut.into())
            }
        }
    }
}

async fn read_all(stream: Option<impl AsyncRead + Unpin>) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if let Some(mut stream) = stream {
        stream.read_to_end(&mut bytes).await?;
    }
    Ok(bytes)
}

/// A running command and all it has started. Dropping it kills them.
#[derive(Debug)]
pub struct Child {
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
    group: Box<dyn ChildWrapper>,
    /// Set once nothing of the group is left. Its id may be another's after.
    ended: Option<ExitStatus>,
}

impl Child {
    /// The command's process id, until it has ended.
    pub fn id(&self) -> Option<u32> {
        self.group.id()
    }

    /// Closes any stdin pipe still held here, waits for the command to end,
    /// then ends what it left running. Take `stdin` first to keep writing.
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        drop(self.stdin.take());
        if let Some(status) = self.ended {
            return Ok(status);
        }
        let status = self.group.inner_mut().wait().await?;
        self.sweep().await?;
        self.ended = Some(status);
        Ok(status)
    }

    /// Asks the command to end so it can clean up, and kills it and all it
    /// started after `grace`. Windows has nothing to ask with: it is killed.
    pub async fn stop(&mut self, grace: Duration) -> io::Result<ExitStatus> {
        #[cfg(unix)]
        if self.ended.is_none()
            && self.group.inner().signal(libc::SIGTERM).is_ok()
            && let Ok(result) = timeout(grace, self.wait()).await
        {
            return result;
        }
        #[cfg(windows)]
        let _ = grace;
        self.kill().await
    }

    /// Let an active Claude process group close its account files before reaping it.
    #[doc(hidden)]
    pub async fn stop_claude(&mut self, grace: Duration) -> io::Result<ExitStatus> {
        #[cfg(unix)]
        if self.ended.is_none()
            && self.group.signal(libc::SIGTERM).is_ok()
            && let Ok(Ok(status)) = timeout(grace, self.wait()).await
        {
            return Ok(status);
        }
        #[cfg(windows)]
        let _ = grace;
        self.kill().await
    }

    /// Kills the command and all it started, and waits until they are gone.
    pub async fn kill(&mut self) -> io::Result<ExitStatus> {
        if self.ended.is_none() {
            // fails when it has just ended by itself
            let _ = self.group.start_kill();
        }
        self.wait().await
    }

    async fn sweep(&mut self) -> io::Result<()> {
        let _ = self.group.start_kill();
        let gone = async {
            // Waits for a Windows job to be empty. On Unix it collects what was
            // handed to this process as init, in a container.
            self.group.wait().await?;
            // A signal to a Unix group misses a process being forked as it is
            // sent, so it is sent until it finds nobody.
            #[cfg(unix)]
            while self.group.start_kill().is_ok() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok(())
        };
        timeout(SWEEP, gone).await.unwrap_or_else(|_| {
            Err(io::Error::new(
                ErrorKind::TimedOut,
                "part of the process tree won't end",
            ))
        })
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if self.ended.is_none() {
            let _ = self.group.start_kill();
        }
    }
}

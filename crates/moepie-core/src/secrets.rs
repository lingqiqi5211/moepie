//! The macOS generic-password interface. Other platforms can only supply
//! a test executable. Never expose a command, argument or process output.
use crate::{logins::Secret, proc::Command as Tool};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Output,
    time::Duration,
};
use tokio::time::Instant;

mod write;
pub(crate) use write::Mode;

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("no keychain item")]
    Missing,
    #[error("keychain item already exists")]
    Duplicate,
    #[error("keychain access refused")]
    Refused,
    #[error("keychain locked or interaction not allowed")]
    Locked,
    #[error("keychain timed out")]
    Timeout,
    #[error("keychain unavailable")]
    Unavailable,
}
/// Synthetic helpers can report progress without disclosing arguments or output.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FixtureEvent {
    Start,
    Exit {
        code: Option<i32>,
        stdout: usize,
        stderr: usize,
    },
    Io {
        kind: ErrorKind,
        os: Option<i32>,
    },
}

type Observer = dyn Fn(&'static str, FixtureEvent) + Send + Sync;

pub struct Security {
    observer: Option<Box<Observer>>,
    script: Option<PathBuf>,
    program: PathBuf,
    keychain: Option<PathBuf>,
    ask: Duration,
    wait: Duration,
}
impl Security {
    pub(crate) fn commands(program: PathBuf, script: Option<PathBuf>, wait: Duration) -> Self {
        Self {
            observer: None,
            program,
            script,
            keychain: None,
            ask: wait,
            wait,
        }
    }
    #[cfg(target_os = "macos")]
    pub fn system() -> Self {
        Self {
            ask: Duration::from_secs(120),
            ..Self::commands(
                "/usr/bin/security".into(),
                Some("/usr/bin/osascript".into()),
                Duration::from_secs(10),
            )
        }
    }
    /// CI can exercise a newly created, explicitly named temporary keychain.
    #[cfg(target_os = "macos")]
    #[doc(hidden)]
    pub fn isolated(path: &Path) -> Result<Self, Error> {
        if !path.is_absolute() {
            return Err(Error::Unavailable);
        }
        Ok(Self {
            keychain: Some(path.to_owned()),
            ..Self::system()
        })
    }
    #[doc(hidden)]
    pub fn fixture(program: &Path, ask: Duration, wait: Duration) -> Result<Self, Error> {
        if !program.is_absolute() {
            return Err(Error::Unavailable);
        }
        Ok(Self {
            ask,
            ..Self::commands(program.into(), None, wait)
        })
    }
    /// A synthetic backend never looks up a script runner on the host.
    #[doc(hidden)]
    pub fn with_script(mut self, script: &Path) -> Result<Self, Error> {
        if !script.is_absolute() || self.script.is_some() {
            return Err(Error::Unavailable);
        }
        self.script = Some(script.to_owned());
        Ok(self)
    }
    #[doc(hidden)]
    pub fn observed_fixture(
        program: &Path,
        ask: Duration,
        wait: Duration,
        observe: impl Fn(&'static str, FixtureEvent) + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        let mut fixture = Self::fixture(program, ask, wait)?;
        fixture.observer = Some(Box::new(observe));
        Ok(fixture)
    }
    pub async fn find(&self, service: &str, account: &str) -> Result<Secret, Error> {
        let out = self.execute(service, account, Action::Find).await?;
        let text = out.trim_ascii();
        Ok(Secret(decode(text).unwrap_or_else(|| text.to_vec())))
    }
    pub(crate) async fn find_printed(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Vec<u8>, Error> {
        let mut out = self.execute(service, account, Action::Find).await?;
        // `security -w` appends a line terminator to the printed value.
        if out.last() == Some(&b'\n') {
            out.pop();
        }
        Ok(out)
    }
    /// Read attributes only. Asking for the password here would trigger UI.
    pub async fn stat(&self, service: &str, account: &str) -> Result<String, Error> {
        let out = self.execute(service, account, Action::Stat).await?;
        String::from_utf8_lossy(&out)
            .lines()
            .filter_map(|line| line.split_once("\"mdat\"<timedate>="))
            .map(|(_, date)| date.trim())
            .find(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or(Error::Unavailable)
    }
    pub async fn put(&self, service: &str, account: &str, secret: &Secret) -> Result<(), Error> {
        self.write((service, account), &secret.0, Mode::Upsert)
            .await
    }
    pub async fn remove(&self, service: &str, account: &str) -> Result<(), Error> {
        match self.execute(service, account, Action::Remove).await {
            Ok(_) | Err(Error::Missing) => Ok(()),
            Err(e) => Err(e),
        }
    }
    async fn execute(
        &self,
        service: &str,
        account: &str,
        action: Action<'_>,
    ) -> Result<Vec<u8>, Error> {
        let limit = if matches!(action, Action::Find) {
            self.ask
        } else {
            self.wait
        };
        self.execute_until(service, account, action, Instant::now() + limit)
            .await
    }

    async fn execute_until(
        &self,
        service: &str,
        account: &str,
        action: Action<'_>,
        deadline: Instant,
    ) -> Result<Vec<u8>, Error> {
        if service.trim().is_empty() || account.trim().is_empty() {
            return Err(Error::Unavailable);
        }
        let command = Tool::new(&self.program);
        let command = match action {
            Action::Find | Action::Stat => command.arg("find-generic-password"),
            Action::Put(_) => command.args(["add-generic-password", "-U"]),
            Action::Remove => command.arg("delete-generic-password"),
        }
        .args(["-s", service, "-a", account]);
        let mut command = match action {
            Action::Find => command.arg("-w"),
            Action::Put(value) => command.args(["-w", value]),
            _ => command,
        };
        if let Some(path) = &self.keychain {
            command = command.arg(path);
        }
        let operation = match action {
            Action::Find => "find",
            Action::Stat => "stat",
            Action::Put(_) => "put",
            Action::Remove => "delete",
        };
        let out = self
            .observe(operation, deadline, async {
                command
                    .output(deadline.saturating_duration_since(Instant::now()))
                    .await
            })
            .await?;
        exit_status(&out)?;
        Ok(out.stdout)
    }

    async fn observe(
        &self,
        operation: &'static str,
        deadline: Instant,
        run: impl Future<Output = std::io::Result<Output>>,
    ) -> Result<Output, Error> {
        if Instant::now() >= deadline {
            return Err(Error::Timeout);
        }
        if let Some(report) = &self.observer {
            report(operation, FixtureEvent::Start);
        }
        let result = run.await;
        if let Some(report) = &self.observer {
            report(
                operation,
                match &result {
                    Ok(out) => FixtureEvent::Exit {
                        code: out.status.code(),
                        stdout: out.stdout.len(),
                        stderr: out.stderr.len(),
                    },
                    Err(e) => FixtureEvent::Io {
                        kind: e.kind(),
                        os: e.raw_os_error(),
                    },
                },
            );
        }
        result.map_err(|e| match e.kind() {
            ErrorKind::TimedOut => Error::Timeout,
            _ => Error::Unavailable,
        })
    }
}

// security exits with the low byte of the OSStatus.
fn exit_status(out: &Output) -> Result<(), Error> {
    match out.status.code() {
        Some(0) => Ok(()),
        Some(44) => Err(Error::Missing),
        Some(45) => Err(Error::Duplicate),
        Some(51 | 128) => Err(Error::Refused),
        Some(36) => Err(Error::Locked),
        _ => Err(Error::Unavailable),
    }
}
enum Action<'a> {
    Find,
    Stat,
    Put(&'a str),
    Remove,
}
// security can print UTF-8 JSON as hex. Preserve ordinary all-hex passwords
// unless the decoded value is itself valid JSON, as in the existing reader.
fn decode(text: &[u8]) -> Option<Vec<u8>> {
    if text.is_empty() || !text.len().is_multiple_of(2) || !text.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let decoded = text
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect::<Option<Vec<_>>>()?;
    serde_json::from_slice::<serde::de::IgnoredAny>(&decoded).ok()?;
    Some(decoded)
}

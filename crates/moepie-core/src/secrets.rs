//! The macOS generic-password interface. Other platforms can only supply
//! a test executable. Never expose a command, argument or process output.
use crate::{logins::Secret, proc::Command as Tool};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("no keychain item")]
    Missing,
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
    program: PathBuf,
    keychain: Option<PathBuf>,
    ask: Duration,
    wait: Duration,
}
impl Security {
    #[cfg(target_os = "macos")]
    pub fn system() -> Self {
        Self {
            observer: None,
            program: "/usr/bin/security".into(),
            keychain: None,
            ask: Duration::from_secs(120),
            wait: Duration::from_secs(10),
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
            observer: None,
            program: program.into(),
            keychain: None,
            ask,
            wait,
        })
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
        let value = std::str::from_utf8(&secret.0).map_err(|_| Error::Unavailable)?;
        self.execute(service, account, Action::Put(value))
            .await
            .map(drop)
    }
    pub(crate) fn interactive_put_line(
        &self,
        (service, account): (&str, &str),
        bytes: &[u8],
        update: bool,
    ) -> Result<String, Error> {
        fn word(value: &str) -> bool {
            !value.is_empty()
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.:+/=".contains(&b))
        }
        use std::fmt::Write as _;
        if ![service, account].into_iter().all(word) {
            return Err(Error::Unavailable);
        }
        let flag = if update { " -U" } else { "" };
        let mut line = format!("add-generic-password{flag} -s {service} -a {account}");
        if let Some(value) = std::str::from_utf8(bytes).ok().filter(|text| word(text)) {
            write!(&mut line, " -w {value}").map_err(|_| Error::Unavailable)?;
        } else {
            line.push_str(" -X ");
            for byte in bytes {
                write!(&mut line, "{byte:02x}").map_err(|_| Error::Unavailable)?;
            }
        }
        if let Some(path) = &self.keychain {
            let path = path
                .to_str()
                .filter(|path| word(path))
                .ok_or(Error::Unavailable)?;
            write!(&mut line, " {path}").map_err(|_| Error::Unavailable)?;
        }
        line.push('\n');
        // The interactive reader uses a 4096-byte buffer including its NUL.
        if line.len() > 4095 {
            return Err(Error::Unavailable);
        }
        Ok(line)
    }

    /// `security -i` can exit zero after reporting a command failure.
    pub(crate) async fn run_interactive(&self, line: String) -> Result<(), Error> {
        let mut child = Tool::new(&self.program)
            .arg("-i")
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .map_err(|_| Error::Unavailable)?;
        let mut stdin = child.stdin.take().ok_or(Error::Unavailable)?;
        let stderr = child.stderr.take().ok_or(Error::Unavailable)?;
        let mut diagnostic = Vec::new();
        let write = async move { stdin.write_all(line.as_bytes()).await };
        let read = async { stderr.take(16384).read_to_end(&mut diagnostic).await };
        let result = timeout(self.wait, async {
            tokio::try_join!(child.wait(), write, read)
        })
        .await;
        match result {
            Ok(Ok((status, (), _))) if status.success() && !interactive_error(&diagnostic) => {
                Ok(())
            }
            Ok(_) => {
                let _ = child.kill().await;
                Err(Error::Unavailable)
            }
            Err(_) => {
                let _ = child.kill().await;
                Err(Error::Timeout)
            }
        }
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
        let limit = if matches!(action, Action::Find) {
            self.ask
        } else {
            self.wait
        };
        let operation = match action {
            Action::Find => "find",
            Action::Stat => "stat",
            Action::Put(_) => "put",
            Action::Remove => "delete",
        };
        if let Some(report) = &self.observer {
            report(operation, FixtureEvent::Start);
        }
        let result = command.output(limit).await;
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
        let out = result.map_err(|e| match e.kind() {
            ErrorKind::TimedOut => Error::Timeout,
            _ => Error::Unavailable,
        })?;
        // security exits with the low byte of the OSStatus.
        match out.status.code() {
            Some(0) => Ok(out.stdout),
            Some(44) => Err(Error::Missing),
            Some(51 | 128) => Err(Error::Refused),
            Some(36) => Err(Error::Locked),
            _ => Err(Error::Unavailable),
        }
    }
}
fn interactive_error(diagnostic: &[u8]) -> bool {
    String::from_utf8_lossy(diagnostic).lines().any(|line| {
        let line = line.trim();
        line.starts_with("security:")
            || ["SecKeychain", "SecItem", "OSStatus", "errSec"]
                .iter()
                .any(|mark| line.contains(mark))
    })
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

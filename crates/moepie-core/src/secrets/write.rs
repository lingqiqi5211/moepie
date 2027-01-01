//! Keep the short command and the long-value script on stdin. Only a runner
//! that gives no status can use the 0.1.x command-line fallback.
use super::{Action, Error, Security, Tool, exit_status};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    io::{self, ErrorKind},
    process::{Output, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{Instant, timeout_at},
};

const SCRIPT: &str = include_str!("keychain_long.js");
const CLEANUP: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Upsert,
    Create,
    Replace,
}

struct Item<'a> {
    store: &'a Security,
    service: &'a str,
    account: &'a str,
    deadline: Instant,
}

impl Security {
    fn item<'a>(&'a self, (service, account): (&'a str, &'a str)) -> Result<Item<'a>, Error> {
        if service.trim().is_empty() || account.trim().is_empty() {
            return Err(Error::Unavailable);
        }
        Ok(Item {
            store: self,
            service,
            account,
            deadline: Instant::now() + self.wait,
        })
    }

    // Antigravity preflights both the proposed write and the possible rollback.
    pub(crate) fn check_put(
        &self,
        key: (&str, &str),
        bytes: &[u8],
        update: bool,
    ) -> Result<(), Error> {
        let item = self.item(key)?;
        if item.line(bytes, update).is_none()
            && (self.script.is_none() || !update && item.line(b"{}", false).is_none())
        {
            return Err(Error::Unavailable);
        }
        Ok(())
    }

    pub(crate) async fn write(
        &self,
        key: (&str, &str),
        bytes: &[u8],
        mode: Mode,
    ) -> Result<(), Error> {
        let item = self.item(key)?;
        if let Some(line) = item.line(bytes, mode != Mode::Create) {
            return item.interactive(line).await;
        }
        if self.script.is_none() {
            return Err(Error::Unavailable);
        }
        // When the caller compared against absence, never try a replacement first.
        if mode != Mode::Create {
            match item.replace(bytes).await {
                Err(Error::Missing) if mode == Mode::Upsert => (),
                result => return result,
            }
        }
        item.create(bytes, mode).await
    }
}

impl Item<'_> {
    fn line(&self, bytes: &[u8], update: bool) -> Option<Vec<u8>> {
        let mut line = b"add-generic-password".to_vec();
        if update {
            line.extend_from_slice(b" -U");
        }
        line.extend_from_slice(b" -s ");
        escape(&mut line, self.service.as_bytes())?;
        line.extend_from_slice(b" -a ");
        escape(&mut line, self.account.as_bytes())?;
        line.extend_from_slice(b" -w ");
        escape(&mut line, bytes)?;
        if let Some(path) = &self.store.keychain {
            line.push(b' ');
            escape(&mut line, path.as_os_str().as_encoded_bytes())?;
        }
        line.push(b'\n');
        // security's 4096-byte input buffer also has to hold the final NUL.
        (line.len() <= 4095).then_some(line)
    }

    async fn interactive(&self, line: Vec<u8>) -> Result<(), Error> {
        let command = Tool::new(&self.store.program).arg("-i");
        let out = self
            .store
            .observe("put", self.deadline, feed(command, &line, self.deadline))
            .await?;
        exit_status(&out)?;
        // security -i exits zero even for a failed command. Ignore unrelated
        // runtime warnings, including those before the actual failure.
        for line in String::from_utf8_lossy(&out.stderr).lines().map(str::trim) {
            if line.starts_with("security:")
                || ["SecKeychain", "SecItem", "OSStatus", "errSec"]
                    .iter()
                    .any(|word| line.contains(word))
            {
                return Err(
                    if line.contains("-25299")
                        || line.contains("errSecDuplicateItem")
                        || line.contains("already exists")
                    {
                        Error::Duplicate
                    } else {
                        Error::Unavailable
                    },
                );
            }
        }
        Ok(())
    }

    async fn create(&self, bytes: &[u8], mode: Mode) -> Result<(), Error> {
        // Let security create the ACL. Never pass -U for the placeholder.
        let line = self.line(b"{}", false).ok_or(Error::Unavailable)?;
        let creation = self.interactive(line).await;
        if let Err(error) = creation
            && (mode != Mode::Upsert || error == Error::Timeout)
        {
            return Err(error);
        }
        // Another writer may have won the race. Upsert checks the item once
        // more without relying on the wording of security's diagnostic.
        match (creation, self.replace(bytes).await) {
            (Ok(()), Err(error)) => {
                self.cleanup().await;
                Err(error)
            }
            (Err(reason), Err(Error::Missing)) => Err(reason),
            (_, result) => result,
        }
    }

    async fn cleanup(&self) {
        // A timed-out write may have landed. Give verification and removal one
        // small independent budget. Never turn the original failure into success.
        let end = Instant::now() + CLEANUP;
        let run = |action| {
            self.store
                .execute_until(self.service, self.account, action, end)
        };
        if let Ok(value) = run(Action::Find).await
            && matches!(value.as_slice(), b"{}" | b"{}\n")
        {
            let _ = run(Action::Remove).await;
        }
    }

    async fn replace(&self, bytes: &[u8]) -> Result<(), Error> {
        let runner = self.store.script.as_ref().ok_or(Error::Unavailable)?;
        let mut data = serde_json::json!({
            "service": STANDARD.encode(self.service),
            "account": STANDARD.encode(self.account),
            "secret": STANDARD.encode(bytes),
        });
        if let Some(path) = &self.store.keychain {
            let mut path = path.as_os_str().as_encoded_bytes().to_vec();
            path.push(0);
            data["keychain"] = STANDARD.encode(path).into();
        }
        let script = SCRIPT.replacen("INPUT", &data.to_string(), 1);
        let command = Tool::new(runner).args(["-l", "JavaScript", "-"]);
        let output = self
            .store
            .observe(
                "script",
                self.deadline,
                feed(command, script.as_bytes(), self.deadline),
            )
            .await;
        match output {
            Err(Error::Timeout) => return Err(Error::Timeout),
            Ok(out) => {
                if let Ok(status) = String::from_utf8_lossy(&out.stdout).trim().parse::<i32>() {
                    return match status {
                        0 if out.status.success() => Ok(()),
                        -25300 if out.status.success() => Err(Error::Missing),
                        -25293 | -128 => Err(Error::Refused),
                        -25308 => Err(Error::Locked),
                        _ => Err(Error::Unavailable),
                    };
                }
            }
            Err(_) => (),
        }
        // Preserve renewed logins on Macs without a working script runner. An
        // explicitly isolated keychain must exercise the actual script in CI.
        if self.store.keychain.is_some() {
            return Err(Error::Unavailable);
        }
        let value = std::str::from_utf8(bytes).map_err(|_| Error::Unavailable)?;
        self.store
            .execute_until(
                self.service,
                self.account,
                Action::Put(value),
                self.deadline,
            )
            .await
            .map(drop)
    }
}

// security's lexer consumes a backslash per byte, even within a UTF-8 character.
fn escape(line: &mut Vec<u8>, value: &[u8]) -> Option<()> {
    if value.is_empty() {
        return None;
    }
    for &byte in value {
        if byte.is_ascii_control() || line.len() >= 4095 {
            return None;
        }
        if !byte.is_ascii_alphanumeric() && !b"_./:,@%+=-".contains(&byte) {
            line.push(b'\\');
        }
        line.push(byte);
    }
    Some(())
}

async fn feed(command: Tool, input: &[u8], deadline: Instant) -> io::Result<Output> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or(ErrorKind::BrokenPipe)?;
    let mut stdout = child.stdout.take().ok_or(ErrorKind::BrokenPipe)?;
    let mut stderr = child.stderr.take().ok_or(ErrorKind::BrokenPipe)?;
    let mut reply = Vec::new();
    let mut diagnostic = Vec::new();
    let write = async move { stdin.write_all(input).await };
    let run = async {
        let (status, sent, read, err) = tokio::join!(
            child.wait(),
            write,
            stdout.read_to_end(&mut reply),
            stderr.read_to_end(&mut diagnostic)
        );
        read?;
        err?;
        let status = status?;
        if status.success() {
            sent?;
        }
        Ok(Output {
            status,
            stdout: reply,
            stderr: diagnostic,
        })
    };
    match timeout_at(deadline, run).await {
        Ok(result) => result,
        Err(_) => {
            let _ = child.kill().await;
            Err(ErrorKind::TimedOut.into())
        }
    }
}

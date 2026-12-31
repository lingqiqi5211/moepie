//! Only the reader of this pipe pair can complete calls made on it. A cancelled
//! write never leaves a partial frame in front of the next one.
use super::{host::Failure, loads::Loads, *};
use crate::proc::Child;
use std::{
    process::Stdio,
    sync::{Arc, LazyLock, RwLock},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader},
    sync::mpsc,
    task::JoinHandle,
    time::{Instant, timeout_at},
};

pub type Logger = Arc<dyn Fn(&str) + Send + Sync>;

pub fn diagnostic(raw: &str) -> String {
    // Body and account fields have no place in a plugin diagnostic, even
    // when they contain no recognizable credential. Apply outage rules to
    // the whole remaining line before the UTF-8 byte cutoff.
    static PRIVATE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
        r#"(?i-u)\b(?:account(?:[_-]?(?:id|key|name)|s)?|messages?|prompt|input|content|(?:request[_-]?)?body|request|credentials?|refresh|access|authorization|cookie|headers?|auth|session|api[_-]?key|user(?:[_-]?(?:name|id))?|email)[\s"'\\]*(?:[:=]|\s+)|\b[\w.-]+#[\w.-]+"#
    ).expect("diagnostic fields")
    });
    // Match outage's 32 KiB scan budget. Keep an extra code point so its
    // whole-word guard still recognizes a truncated credential.
    const SCAN: usize = (32 << 10) + 4;
    let raw = &raw[..raw.floor_char_boundary(raw.len().min(SCAN))];
    let line = raw.replace(char::is_control, " ");
    // Keep known plugin names intact without exempting headers such as X-Auth.
    static PACKAGE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r#"(?-u)(?:^|[\s"'])(?:@[a-z0-9._~-]+/[a-z0-9._~-]+|opencode-[a-z0-9._~-]+)-$"#,
        )
        .expect("plugin name")
    });
    let safe = if let Some(field) = PRIVATE.find_iter(&line).find(|field| {
        !(field
            .as_str()
            .split(|c: char| !c.is_ascii_alphabetic())
            .next()
            == Some("auth")
            && PACKAGE.is_match(&line[..field.start()]))
    }) {
        format!("{}[redacted]", &line[..field.start()])
    } else {
        line
    };
    let mut out = crate::outage::clean_diagnostic(&safe, MAX_REASON);
    out.truncate(out.floor_char_boundary(MAX_REASON.min(out.len())));
    out
}

async fn line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    limit: usize,
    log: bool,
) -> Result<Vec<u8>, Failure> {
    let mut bytes = Vec::new();
    loop {
        let part = reader.fill_buf().await.map_err(|_| Failure::Exit)?;
        if part.is_empty() {
            return if bytes.is_empty() {
                Err(Failure::Exit)
            } else if log {
                Ok(bytes)
            } else {
                Err(Failure::Protocol)
            };
        }
        let end = part.iter().position(|b| *b == b'\n');
        let n = end.unwrap_or(part.len());
        if !log && n + bytes.len() > limit {
            return Err(Failure::Protocol);
        }
        bytes.extend_from_slice(&part[..n.min(limit - bytes.len())]);
        reader.consume(n + usize::from(end.is_some()));
        if end.is_some() {
            return Ok(bytes);
        }
    }
}

pub(super) async fn logs(stream: impl AsyncRead + Unpin, log: Logger) {
    let mut reader = BufReader::new(stream);
    while let Ok(bytes) = line(&mut reader, MAX_LOG_LINE, true).await {
        let safe = diagnostic(&String::from_utf8_lossy(&bytes));
        if !safe.is_empty() {
            log(&safe);
        }
    }
}

pub(super) struct Session {
    pub child: Child,
    // Retain the executable's cache lock until the child has exited.
    _launch: Launch,
    frames: mpsc::Receiver<Result<FromHost, Failure>>,
    pub rpc: Arc<rpc::Channel>,
    stderr: JoinHandle<()>,
    tasks: [JoinHandle<()>; 2],
    pub renewing: u32,
    pub heavy: bool,
    pub loads: Arc<RwLock<Loads>>,
    pub cancelled_through: u32,
    pub log: Logger,
}

pub async fn receive_frame(
    frames: &mut mpsc::Receiver<Result<FromHost, Failure>>,
    wait: impl Future<Output = std::io::Result<std::process::ExitStatus>>,
) -> Result<FromHost, Failure> {
    tokio::select! {
        biased;
        frame = frames.recv() => frame.ok_or(Failure::Exit)?,
        result = wait => {
            result.map_err(|_| Failure::Sweep)?;
            frames.recv().await.ok_or(Failure::Exit)?
        },
    }
}

impl Session {
    pub fn spawn(launch: &Launch, gateway: Option<&str>) -> Result<Self, Failure> {
        let log = launch.log.clone();
        let mut command = (launch.command)();
        if let Some(at) = gateway {
            command = command.env("MAGPIE_ADDR", at);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| Failure::Start)?;
        let mut stdin = child.stdin.take().ok_or(Failure::Start)?;
        let mut stdout = BufReader::new(child.stdout.take().ok_or(Failure::Start)?);
        let stderr = tokio::spawn(logs(
            child.stderr.take().ok_or(Failure::Start)?,
            log.clone(),
        ));
        let (tx, frames) = mpsc::channel(8);
        let rpc = Arc::new(rpc::Channel::new(launch.credentials.clone()));
        let writes = rpc.clone();
        let errors = tx.clone();
        let write = tokio::spawn(async move {
            loop {
                let packet = writes.write().await;
                if stdin.write_all(&packet.bytes).await.is_err() {
                    let _ = errors.send(Err(Failure::Exit)).await;
                    break;
                }
            }
        });
        let read = tokio::spawn(async move {
            loop {
                let frame = line(&mut stdout, MAX_LINE_BYTES, false)
                    .await
                    .and_then(|bytes| {
                        serde_json::from_slice(&bytes).map_err(|_| Failure::Protocol)
                    });
                let failed = frame.is_err();
                if tx.send(frame).await.is_err() || failed {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            _launch: launch.clone(),
            frames,
            rpc,
            stderr,
            tasks: [read, write],
            renewing: 0,
            heavy: false,
            loads: Arc::default(),
            cancelled_through: 0,
            log,
        })
    }

    pub fn id(&mut self) -> Result<Id, Failure> {
        self.rpc.id()
    }

    pub async fn send(&self, msg: ToHost, end: Instant) -> Result<(), Failure> {
        if Instant::now() >= end {
            return Err(Failure::Timeout);
        }
        self.rpc.control(msg)
    }

    pub async fn recv(&mut self) -> Result<FromHost, Failure> {
        // A grandchild may still own an inherited descriptor when Bun dies.
        // Sweep it, then drain buffered progress before attributing the exit.
        receive_frame(&mut self.frames, self.child.wait()).await
    }

    fn changed(&self, change: rpc::Change) -> Result<(), Failure> {
        if change.account.split('#').next() != Some(change.provider.as_str())
            || change.binding.is_empty()
        {
            return Err(Failure::Protocol);
        }
        if let Some(sender) = self.rpc.changes.get() {
            let _ = sender.send(change);
        }
        Ok(())
    }

    pub fn event(&mut self, msg: FromHost) -> Result<(), Failure> {
        match msg {
            FromHost::SaveAuth { .. }
            | FromHost::ReserveAuth { .. }
            | FromHost::CancelAuth { .. }
            | FromHost::ReleaseAuth { .. } => self.rpc.credential(msg)?,
            FromHost::Auth {
                provider,
                account,
                binding,
                ..
            } => {
                self.rpc
                    .notices
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .bind(&provider, &account, &binding);
                return self.changed(rpc::Change {
                    provider,
                    account,
                    binding,
                    said: None,
                });
            }
            FromHost::SignIn {
                provider,
                account,
                binding,
                said,
                proof,
                ..
            } => {
                if let Some(proof) = proof {
                    self.rpc.sign_in_event(
                        rpc::SignInNotice {
                            provider,
                            account,
                            said,
                            proof,
                        },
                        &binding,
                    )?;
                }
            }
            FromHost::Renewing { count, .. } => self.renewing = count,
            FromHost::Heavy { .. } => self.heavy = true,
            FromHost::Load {
                provider,
                account,
                loads,
                ..
            } => self.loads.write().unwrap_or_else(|e| e.into_inner()).note(
                provider,
                account.unwrap_or_default(),
                loads,
                Instant::now(),
            ),
            FromHost::Prompt { id, .. }
            | FromHost::Validated { id, .. }
            | FromHost::Challenge { id, .. }
            | FromHost::Prepared { id, .. }
            | FromHost::Saved { id, .. }
            | FromHost::Ack { id, .. }
            | FromHost::Providers { id, .. }
            | FromHost::Usage { id, .. }
            | FromHost::Checkin { id, .. }
            | FromHost::LegacyCheckin { id, .. }
            | FromHost::Head { id, .. }
            | FromHost::Received { id, .. }
            | FromHost::Chunk { id, .. }
            | FromHost::End { id, .. }
            | FromHost::Error { id, .. } => return self.rpc.route(id, msg),
            FromHost::OptionsSet { id, .. } if id.get() <= self.cancelled_through => {}
            _ => return Err(Failure::Protocol),
        }
        Ok(())
    }

    pub async fn reap(self) -> Result<(), Failure> {
        self.reap_until(Instant::now() + SHUTDOWN_TIMEOUT).await
    }

    pub async fn reap_until(mut self, end: Instant) -> Result<(), Failure> {
        self.child.kill().await.map_err(|_| Failure::Sweep)?;
        for worker in self.rpc.relays.stop() {
            let _ = timeout_at(end, worker).await;
        }
        let _ = timeout_at(end, &mut self.stderr).await;
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.rpc.finish(Failure::Exit);
        self.rpc.relays.stop();
        for task in &self.tasks {
            task.abort();
        }
        self.stderr.abort();
    }
}

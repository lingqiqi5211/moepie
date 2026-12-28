use super::{
    Host, Invocation, Mode, StartError, interactive,
    launch::{self, Launcher},
    limits::{Limits, Sample},
    records::{self, Record},
    reply::{Output, Reply},
    runs::{Cancel, Runs},
};
use axum::{body::Bytes, http};
use futures_util::{future::BoxFuture, stream};
use moepie_core::{
    accounts::claude::{Claude, Cli, Purpose, Run},
    proc::Child,
};
use std::{io, sync::Arc};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    sync::mpsc,
    task::JoinHandle,
};

const MAX_RUNS: usize = 8;
const BUFFERED_FRAMES: usize = 8;

type Pipe = mpsc::Sender<Result<Bytes, Fault>>;

pub(super) enum Fault {
    Start(StartError),
    Status(http::StatusCode),
    Interrupted,
}

impl From<io::Error> for Fault {
    fn from(_: io::Error) -> Self {
        Self::Interrupted
    }
}

/// The same account host supplies attempts, handovers and shutdown.
#[doc(hidden)]
pub struct NativeHost {
    accounts: Claude,
    launcher: Arc<Launcher>,
    runs: Arc<Runs>,
    handovers: JoinHandle<()>,
}

impl NativeHost {
    pub fn new(accounts: Claude, cli: Cli) -> Self {
        let runs = Arc::new(Runs::new(MAX_RUNS));
        let changes = accounts.handovers();
        let handovers = tokio::spawn({
            let runs = runs.clone();
            async move { runs.watch(changes).await }
        });
        Self {
            accounts,
            launcher: Arc::new(Launcher::new(cli)),
            runs,
            handovers,
        }
    }
}

impl Drop for NativeHost {
    fn drop(&mut self) {
        self.handovers.abort();
    }
}

impl Host for NativeHost {
    fn available(&self) -> bool {
        !self.handovers.is_finished()
    }

    fn start(&self, call: Invocation) -> BoxFuture<'_, Result<reqwest::Response, StartError>> {
        Box::pin(async move {
            let (send, mut receive) = mpsc::channel(BUFFERED_FRAMES);
            let accounts = self.accounts.clone();
            let launcher = self.launcher.clone();
            let mut ticket = self
                .runs
                .start(call.account.clone(), call.deadline, |cancel| async move {
                    let result = run_attempt(&launcher, &accounts, call, &cancel, &send).await;
                    if let Some(item) = match result {
                        Ok(bytes) => Some(Ok(Bytes::from(bytes))),
                        Err(error) if cancel.reason().is_none() => Some(Err(error)),
                        Err(_) => None,
                    } {
                        tokio::select! {
                            biased;
                            _ = cancel.wait() => {},
                            _ = send.send(item) => {},
                        }
                    }
                })
                .map_err(|_| StartError::Unavailable)?;
            match receive.recv().await {
                Some(Ok(bytes)) => {
                    let body = stream::unfold(
                        (Some(bytes), receive, ticket),
                        |(first, mut receive, mut ticket)| async move {
                            let item = match first {
                                Some(bytes) => Ok(bytes),
                                None => match receive.recv().await {
                                    Some(Ok(bytes)) => Ok(bytes),
                                    Some(Err(_)) => Err(io::Error::new(
                                        io::ErrorKind::ConnectionAborted,
                                        "Claude Code reply interrupted",
                                    )),
                                    None => {
                                        ticket.finished().await;
                                        return None;
                                    }
                                },
                            };
                            Some((item, (None, receive, ticket)))
                        },
                    );
                    Ok(response(
                        http::StatusCode::OK,
                        "text/event-stream",
                        reqwest::Body::wrap_stream(body),
                    ))
                }
                failure => {
                    ticket.finished().await;
                    match failure {
                        Some(Err(Fault::Start(error))) => Err(error),
                        Some(Err(Fault::Status(status))) => Ok(rejected(status)),
                        _ => Err(StartError::Transport),
                    }
                }
            }
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            self.runs.shutdown().await;
            self.handovers.abort();
        })
    }
}

fn response(
    status: http::StatusCode,
    mime: &'static str,
    body: reqwest::Body,
) -> reqwest::Response {
    http::Response::builder()
        .status(status)
        .header(http::header::CONTENT_TYPE, mime)
        .body(body)
        .expect("static Claude Code response headers")
        .into()
}

fn rejected(status: http::StatusCode) -> reqwest::Response {
    let error_type = match status {
        http::StatusCode::UNAUTHORIZED => "authentication_error",
        http::StatusCode::FORBIDDEN => "permission_error",
        http::StatusCode::TOO_MANY_REQUESTS => "rate_limit_error",
        http::StatusCode::NOT_FOUND => "not_found_error",
        http::StatusCode::BAD_REQUEST => "invalid_request_error",
        _ => "api_error",
    };
    let body = serde_json::json!({"type":"error", "error":{"type":error_type,"message":"Claude Code reported a model request failure"}});
    response(status, "application/json", body.to_string().into())
}

async fn run_attempt(
    launcher: &Launcher,
    accounts: &Claude,
    call: Invocation,
    cancel: &Cancel,
    send: &Pipe,
) -> Result<Vec<u8>, Fault> {
    if launch::has_tools(&call.request) {
        return Err(match call.mode {
            Mode::Interactive => Fault::Start(StartError::InteractiveUnavailable(
                "the interactive tool bridge is unavailable",
            )),
            Mode::Print => Fault::Status(http::StatusCode::BAD_REQUEST),
        });
    }
    let input = match call.mode {
        Mode::Interactive => {
            Input::Interactive(interactive::prompt(&call.request).map_err(Fault::Start)?)
        }
        Mode::Print => Input::Print(
            launch::print_input(&call).map_err(|_| Fault::Status(http::StatusCode::BAD_REQUEST))?,
        ),
    };
    let run = tokio::select! {
        biased;
        _ = cancel.wait() => return Err(Fault::Interrupted),
        prepared = accounts.prepare_run(&call.account, Purpose::Reply) => prepared.map_err(|_| Fault::Start(StartError::Unavailable))?,
    };
    cancel.located(run.active());
    let outcome = if run.user() == call.user {
        run_verified(launcher, &call, &run, (input, send), cancel).await
    } else {
        Err(Fault::Start(StartError::Unavailable))
    };
    let rejected = matches!(outcome, Err(Fault::Status(http::StatusCode::UNAUTHORIZED)));
    let finished = run.finish(rejected).await;
    match (outcome, rejected, finished) {
        (Ok(_), _, Err(_)) => Err(Fault::Interrupted),
        (Err(Fault::Status(http::StatusCode::UNAUTHORIZED)), true, Err(error))
            if error != moepie_core::accounts::Error::Unavailable =>
        {
            Err(Fault::Interrupted)
        }
        (outcome, _, _) => outcome,
    }
}

enum Input {
    Interactive(String),
    Print(Vec<u8>),
}

async fn run_verified(
    launcher: &Launcher,
    call: &Invocation,
    run: &Run,
    (input, send): (Input, &Pipe),
    cancel: &Cancel,
) -> Result<Vec<u8>, Fault> {
    let work = launcher.workspace()?;
    let mut command = launcher.command(&work, call).map_err(Fault::Start)?;
    let source = match input {
        Input::Interactive(text) => {
            let turn = interactive::Turn::new(run.directory(), work.path(), text)?;
            command = command.args(["--session-id", turn.id()]);
            Source::Interactive(Box::new(turn))
        }
        Input::Print(bytes) => Source::Print(bytes),
    };
    let proxy = tokio::select! {
        biased;
        _ = cancel.wait() => return Err(Fault::Interrupted),
        resolved = call.proxy.resolve(run) => resolved.map_err(|_| Fault::Start(StartError::Proxy))?,
    };
    let result = if cancel.reason().is_some() {
        Err(Fault::Interrupted)
    } else {
        match proxy.apply(run.apply(command)).spawn() {
            Ok(mut child) => drive(&mut child, call, run, (source, send), cancel).await,
            Err(_) if call.mode == Mode::Interactive => {
                Err(Fault::Start(StartError::InteractiveUnavailable(
                    "could not start Claude Code in a pseudo-terminal",
                )))
            }
            Err(error) => Err(error.into()),
        }
    };
    proxy.close().await;
    result
}

enum Source {
    Interactive(Box<interactive::Turn>),
    Print(Vec<u8>),
}

async fn drive(
    child: &mut Child,
    call: &Invocation,
    run: &Run,
    (mut source, send): (Source, &Pipe),
    cancel: &Cancel,
) -> Result<Vec<u8>, Fault> {
    // Keep ownership of Child and its transcript in the worker while either
    // side can block. Reap the tree before cleaning up its files or proxy.
    let result = tokio::select! {
        biased;
        _ = cancel.wait() => Err(Fault::Interrupted),
        result = async {
            match &mut source {
                Source::Interactive(turn) => turn.reply(child, &call.model, call.deadline).await,
                Source::Print(input) => print(child, call, run, std::mem::take(input), (send, cancel)).await,
            }
        } => result,
    };
    child.kill().await?;
    result
}

async fn print(
    child: &mut Child,
    call: &Invocation,
    run: &Run,
    input: Vec<u8>,
    (send, cancel): (&Pipe, &Cancel),
) -> Result<Vec<u8>, Fault> {
    let mut stdin = child.stdin.take().ok_or(Fault::Interrupted)?;
    let mut reader = BufReader::new(child.stdout.take().ok_or(Fault::Interrupted)?);
    let write = async move { stdin.write_all(&input).await.map_err(Fault::from) };
    let read = print_reply(&mut reader, call, run, send, cancel);
    let ((), result) = tokio::try_join!(write, read)?;
    let mut discard = tokio::io::sink();
    let (_, status) = tokio::try_join!(tokio::io::copy(&mut reader, &mut discard), child.wait())?;
    if status.success() {
        Ok(result)
    } else {
        Err(Fault::Interrupted)
    }
}

async fn print_reply(
    reader: &mut BufReader<tokio::process::ChildStdout>,
    call: &Invocation,
    run: &Run,
    send: &Pipe,
    cancel: &Cancel,
) -> Result<Vec<u8>, Fault> {
    let mut reply = Reply::new(call.model.clone(), call.request.format.is_some());
    let mut buffer = Vec::new();
    let mut limits = Limits::default();
    let mut sequence = 0;
    limits.begin(0);
    loop {
        let record = records::next(reader, &mut buffer)
            .await?
            .ok_or(Fault::Interrupted)?;
        if let Record::RateLimitEvent { rate_limit_info } = &record {
            // The reader belongs to one process and turn. A later or repeated
            // sample cannot be handed over to another account lease.
            sequence += 1;
            limits
                .observe(
                    Sample { turn: 0, sequence },
                    &rate_limit_info.limits(),
                    cancel,
                    run,
                )
                .map_err(|_| Fault::Interrupted)?;
        }
        match reply.receive(record)? {
            Output::Waiting => {}
            Output::Bytes(bytes) => send
                .send(Ok(Bytes::from(bytes)))
                .await
                .map_err(|_| Fault::Interrupted)?,
            Output::Finished(bytes) => {
                limits.finish();
                return Ok(bytes);
            }
            Output::Failed(status) => {
                limits.finish();
                return Err(Fault::Status(known_status(status)));
            }
        }
    }
}

pub(super) fn known_status(status: Option<u16>) -> http::StatusCode {
    status
        .and_then(|status| http::StatusCode::from_u16(status).ok())
        .filter(|status| status.is_client_error() || status.is_server_error())
        .unwrap_or(http::StatusCode::BAD_GATEWAY)
}

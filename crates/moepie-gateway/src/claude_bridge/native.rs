use super::{
    Host, Invocation, Mode, StartError, interactive,
    launch::{self, Launcher},
    limits::{Limits, Sample},
    records::{self, Record},
    reply::{Output, Reply},
    runs::{Admission, Cancel, Runs, Ticket},
    tool_round::{self, Parked, Tools},
};
use axum::{body::Bytes, http};
use futures_util::{future::BoxFuture, stream};
use moepie_core::{
    accounts::claude::{Claude, Cli, Purpose, Run},
    proc::Child,
};
use std::{io, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout},
    sync::mpsc,
    task::JoinHandle,
};

const BUFFERED_FRAMES: usize = 8;

pub(super) type Pipe = mpsc::Sender<Result<Chunk, Fault>>;
type Reader = mpsc::Receiver<Result<Chunk, Fault>>;

pub(super) enum Chunk {
    Bytes(Bytes),
    Parked(Bytes),
}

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
    parked: Arc<Parked>,
}

impl NativeHost {
    pub fn new(accounts: Claude, cli: Cli, memory_bytes: Option<u64>) -> Self {
        let runs = Arc::new(Runs::new(default_limit(memory_bytes)));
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
            parked: Arc::default(),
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
            let (send, receive) = mpsc::channel(BUFFERED_FRAMES);
            let ticket = if tool_round::continuation(&call.request) {
                let Some(ticket) = self.parked.continue_run(&call, send) else {
                    return Ok(rejected(http::StatusCode::BAD_REQUEST));
                };
                ticket
            } else {
                self.start_process(call, send).await?
            };
            receive_reply(receive, ticket).await
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            self.runs.shutdown().await;
            self.handovers.abort();
        })
    }
}

pub(super) fn default_limit(memory_bytes: Option<u64>) -> Option<usize> {
    memory_bytes.filter(|bytes| *bytes > 0).map(|bytes| {
        let runs = ((bytes >> 20).saturating_sub(256) / 128).max(1);
        usize::try_from(runs).unwrap_or(usize::MAX)
    })
}

impl NativeHost {
    async fn start_process(&self, call: Invocation, mut send: Pipe) -> Result<Ticket, StartError> {
        let (registration, cancel) = self
            .runs
            .admit(&call.account, call.runs_most, call.deadline)
            .await
            .map_err(|error| match error {
                Admission::Full => StartError::Full,
                Admission::Closed => StartError::Unavailable,
            })?;
        let accounts = self.accounts.clone();
        let launcher = self.launcher.clone();
        let parked = self.parked.clone();
        let expires = if launch::has_tools(&call.request) {
            tokio::time::Instant::now() + Duration::from_secs(30 * 60)
        } else {
            call.deadline
        };
        Ok(registration.spawn(cancel, expires, |cancel| async move {
            let result =
                run_attempt(&launcher, &accounts, call, &cancel, (&mut send, &parked)).await;
            if let Some(item) = match result {
                Ok(bytes) => Some(Ok(Chunk::Bytes(Bytes::from(bytes)))),
                Err(error) if cancel.reason().is_none() => Some(Err(error)),
                Err(_) => None,
            } {
                tokio::select! {
                    biased;
                    _ = cancel.wait() => {},
                    _ = send.send(item) => {},
                }
            }
        }))
    }
}

async fn receive_reply(
    mut receive: Reader,
    mut ticket: Ticket,
) -> Result<reqwest::Response, StartError> {
    let first = match receive.recv().await {
        Some(Ok(chunk)) => chunk,
        failure => {
            ticket.finished().await;
            return match failure {
                Some(Err(Fault::Start(error))) => Err(error),
                Some(Err(Fault::Status(status))) => Ok(rejected(status)),
                _ => Err(StartError::Transport),
            };
        }
    };
    let body = stream::unfold(Some((Some(first), receive, ticket)), |state| async move {
        let (first, mut receive, mut ticket) = state?;
        let frame = if let Some(first) = first {
            Some(Ok(first))
        } else {
            receive.recv().await
        };
        match frame {
            Some(Ok(Chunk::Parked(bytes))) => {
                ticket.park();
                Some((Ok(bytes), None))
            }
            Some(Ok(Chunk::Bytes(bytes))) => Some((Ok(bytes), Some((None, receive, ticket)))),
            Some(Err(_)) => Some((
                Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "Claude Code reply interrupted",
                )),
                None,
            )),
            None => {
                ticket.finished().await;
                None
            }
        }
    });
    Ok(response(
        http::StatusCode::OK,
        "text/event-stream",
        reqwest::Body::wrap_stream(body),
    ))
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
    exchange: (&mut Pipe, &Arc<Parked>),
) -> Result<Vec<u8>, Fault> {
    if call.request.web_search {
        return Err(match call.mode {
            Mode::Interactive => Fault::Start(StartError::InteractiveUnavailable(
                "built-in web search is unavailable for this interactive request",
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
        run_verified(
            launcher,
            input,
            Exchange {
                call: &call,
                run: &run,
                cancel,
                send: exchange.0,
                tools: None,
            },
            exchange.1,
        )
        .await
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

pub(super) struct Exchange<'a> {
    pub call: &'a Invocation,
    pub run: &'a Run,
    pub cancel: &'a Cancel,
    pub send: &'a mut Pipe,
    pub tools: Option<&'a mut Tools>,
}

async fn run_verified(
    launcher: &Launcher,
    input: Input,
    exchange: Exchange<'_>,
    parked: &Arc<Parked>,
) -> Result<Vec<u8>, Fault> {
    let Exchange {
        call,
        run,
        cancel,
        send,
        ..
    } = exchange;
    let work = launcher.workspace()?;
    let mut command = launcher.command(&work, call).map_err(Fault::Start)?;
    let mut tools = if launch::has_tools(&call.request) {
        Some(Tools::open(&call.request, parked.clone()).await?)
    } else {
        None
    };
    command = match &tools {
        Some(tools) => tools.configure(command, launcher.helper()),
        None => command.args(["--mcp-config", "{}"]),
    };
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
        _ = cancel.wait() => Err(Fault::Interrupted),
        resolved = call.proxy.resolve(run) => resolved.map_err(|_| Fault::Start(StartError::Proxy)),
    };
    let proxy = match proxy {
        Ok(proxy) => proxy,
        Err(error) => {
            if let Some(tools) = tools {
                tools.close().await;
            }
            return Err(error);
        }
    };
    let result = if cancel.reason().is_some() {
        Err(Fault::Interrupted)
    } else {
        match proxy.apply(run.apply(command)).spawn() {
            Ok(mut child) => {
                drive(
                    &mut child,
                    source,
                    Exchange {
                        call,
                        run,
                        cancel,
                        send,
                        tools: tools.as_mut(),
                    },
                )
                .await
            }
            Err(_) if call.mode == Mode::Interactive => {
                Err(Fault::Start(StartError::InteractiveUnavailable(
                    "could not start Claude Code in a pseudo-terminal",
                )))
            }
            Err(error) => Err(error.into()),
        }
    };
    if let Some(tools) = tools {
        tools.close().await;
    }
    proxy.close().await;
    result
}

enum Source {
    Interactive(Box<interactive::Turn>),
    Print(Vec<u8>),
}

async fn drive(
    child: &mut Child,
    mut source: Source,
    mut exchange: Exchange<'_>,
) -> Result<Vec<u8>, Fault> {
    // The worker owns the child and transcript even when a client cancels.
    let cancel = exchange.cancel;
    let result = tokio::select! {
        biased;
        _ = cancel.wait() => Err(Fault::Interrupted),
        result = child_reply(child, &mut source, &mut exchange) => result,
    };
    child.kill().await?;
    result
}

async fn child_reply(
    child: &mut Child,
    source: &mut Source,
    exchange: &mut Exchange<'_>,
) -> Result<Vec<u8>, Fault> {
    let stdin = child.stdin.take().ok_or(Fault::Interrupted)?;
    let stdout = child.stdout.take().ok_or(Fault::Interrupted)?;
    match source {
        Source::Interactive(turn) => {
            let reply = turn.reply(stdin, stdout, exchange);
            tokio::pin!(reply);
            tokio::select! {
                biased;
                result = &mut reply => result,
                status = child.wait() => {
                    // Reap the whole tree on early exit, including a tool
                    // helper that was waiting for a result. Then drain the
                    // already written transcript through the same reader.
                    status?;
                    reply.await
                }
            }
        }
        Source::Print(input) => {
            let reply = print(stdin, stdout, std::mem::take(input), exchange);
            let (bytes, status) = tokio::try_join!(reply, async { Ok(child.wait().await?) })?;
            status.success().then_some(bytes).ok_or(Fault::Interrupted)
        }
    }
}

async fn print(
    mut stdin: ChildStdin,
    stdout: ChildStdout,
    input: Vec<u8>,
    exchange: &mut Exchange<'_>,
) -> Result<Vec<u8>, Fault> {
    let mut reader = BufReader::new(stdout);
    let keep_stdin = exchange.tools.is_some();
    let write = async move {
        stdin.write_all(&input).await?;
        Ok::<_, Fault>(keep_stdin.then_some(stdin))
    };
    let read = print_reply(&mut reader, exchange);
    let (stdin, result) = tokio::try_join!(write, read)?;
    drop(stdin);
    tokio::io::copy(&mut reader, &mut tokio::io::sink()).await?;
    Ok(result)
}

async fn print_reply(
    reader: &mut BufReader<tokio::process::ChildStdout>,
    exchange: &mut Exchange<'_>,
) -> Result<Vec<u8>, Fault> {
    let mut reply = Reply::new(
        exchange.call.model.clone(),
        exchange.call.request.format.is_some(),
    );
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
                    exchange.cancel,
                    exchange.run,
                )
                .map_err(|_| Fault::Interrupted)?;
        }
        match exchange.record(&mut reply, record).await? {
            Output::Waiting => {}
            Output::Bytes(bytes) => exchange
                .send
                .send(Ok(Chunk::Bytes(Bytes::from(bytes))))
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

impl Exchange<'_> {
    pub(super) async fn record(
        &mut self,
        reply: &mut Reply,
        record: Record,
    ) -> Result<Output, Fault> {
        if let Some(tools) = &mut self.tools {
            if matches!(record, Record::StreamEvent { .. }) {
                return Ok(Output::Waiting);
            }
            let output = reply.receive(record)?;
            if let Some(message) = reply.take_tool_message() {
                tools
                    .call(self.call, self.cancel, (self.send, reply), message)
                    .await?;
            }
            return Ok(output);
        }
        Ok(reply.receive(record)?)
    }
}

pub(super) fn known_status(status: Option<u16>) -> http::StatusCode {
    status
        .and_then(|status| http::StatusCode::from_u16(status).ok())
        .filter(|status| status.is_client_error() || status.is_server_error())
        .unwrap_or(http::StatusCode::BAD_GATEWAY)
}

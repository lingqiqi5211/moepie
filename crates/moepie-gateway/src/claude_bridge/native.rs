use super::{
    ChildProxy, Host, Invocation, Mode, StartError,
    destination::Destination,
    interactive,
    launch::{self, Launcher, Workspace},
    limits::{Limits, Sample},
    parked_tools::{Continuation, Parked},
    records::{self, Record},
    reply::{Output, Reply},
    runs::{Admission, Cancel, Runs, Ticket},
    sessions::{self, Evidence, Publication, Saved, Shelf},
    tool_round::{self, Tools},
    transcript::Transcript,
};
use axum::{body::Bytes, http};
use futures_util::{future::BoxFuture, stream};
use moepie_core::{
    accounts::claude::{Claude, Cli, Run},
    proc::{Child, Command},
};
use serde_json::Value;
use std::{io, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout},
    sync::mpsc,
    task::JoinHandle,
};

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_wsl.rs"]
mod wsl_tests;

const BUFFERED_FRAMES: usize = 8;
const RUN_LIMIT: Duration = Duration::from_secs(30 * 60);

pub(super) type Pipe = mpsc::Sender<Result<Chunk, Fault>>;
type Reader = mpsc::Receiver<Result<Chunk, Fault>>;
type SelectDestination = BoxFuture<'static, Result<Destination, Fault>>;

pub(super) enum Chunk {
    Bytes(Bytes),
    Parked(Bytes),
    Final(Bytes, Option<Box<Publication>>),
}

pub(super) enum Fault {
    Start(StartError),
    Status(http::StatusCode),
    Model(records::Failure),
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
    shelf: Arc<Shelf>,
}

impl NativeHost {
    pub fn new(accounts: Claude, cli: Cli, memory_bytes: Option<u64>) -> Self {
        let runs = Arc::new(Runs::new(default_limit(memory_bytes)));
        let changes = accounts.handovers();
        let shelf: Arc<Shelf> = Arc::default();
        let handovers = tokio::spawn({
            let runs = runs.clone();
            let shelf = shelf.clone();
            async move { runs.watch(changes, || shelf.clear()).await }
        });
        Self {
            accounts,
            launcher: Arc::new(Launcher::new(cli)),
            runs,
            handovers,
            parked: Arc::default(),
            shelf,
        }
    }
}

impl Drop for NativeHost {
    fn drop(&mut self) {
        self.handovers.abort();
        self.shelf.close();
    }
}

impl Host for NativeHost {
    fn available(&self) -> bool {
        !self.handovers.is_finished()
    }

    fn start(&self, call: Invocation) -> BoxFuture<'_, Result<reqwest::Response, StartError>> {
        let launcher = self.launcher.clone();
        Box::pin(self.start_selected(
            call,
            Box::pin(async move { Destination::select(&launcher).await }),
        ))
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            self.shelf.close();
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
    async fn start_selected(
        &self,
        call: Invocation,
        select: SelectDestination,
    ) -> Result<reqwest::Response, StartError> {
        let (send, receive) = mpsc::channel(BUFFERED_FRAMES);
        let ticket = if tool_round::continuation(&call) {
            match self.parked.continue_run(&call, send.clone()) {
                Continuation::Resumed(ticket) => {
                    drop(send);
                    ticket
                }
                Continuation::Restart(prior) => {
                    if let Some(mut prior) = prior {
                        prior.finished().await;
                    }
                    self.start_process(call, send, select).await?
                }
                Continuation::Rejected => return Ok(rejected(http::StatusCode::BAD_REQUEST)),
            }
        } else {
            self.start_process(call, send, select).await?
        };
        receive_reply(receive, ticket).await
    }

    async fn start_process(
        &self,
        call: Invocation,
        mut send: Pipe,
        select: SelectDestination,
    ) -> Result<Ticket, StartError> {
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
        let shelf = self.shelf.clone();
        // The attempt owns its first-token deadline and drops the ticket on
        // timeout. After delivery begins, only the run limit bounds its lifetime.
        let expires = tokio::time::Instant::now() + RUN_LIMIT;
        Ok(registration.spawn(cancel, expires, |cancel| async move {
            let result = run_attempt(
                (&launcher, select),
                &accounts,
                call,
                &cancel,
                (&mut send, &parked, &shelf),
            )
            .await;
            if let Some(item) = match result {
                Ok((bytes, saved)) => Some(Ok(Chunk::Final(Bytes::from(bytes), saved))),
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
                Some(Err(Fault::Model(failure))) => {
                    Ok(rejected_with(failure.status, failure.message))
                }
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
            Some(Ok(Chunk::Final(bytes, saved))) => {
                if let Some(saved) = saved {
                    ticket.while_live(|| saved.publish());
                }
                Some((Ok(bytes), Some((None, receive, ticket))))
            }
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
    rejected_with(status, "Claude Code reported a model request failure")
}

fn rejected_with(status: http::StatusCode, message: &str) -> reqwest::Response {
    let error_type = match status {
        http::StatusCode::UNAUTHORIZED => "authentication_error",
        http::StatusCode::FORBIDDEN => "permission_error",
        http::StatusCode::TOO_MANY_REQUESTS => "rate_limit_error",
        http::StatusCode::NOT_FOUND => "not_found_error",
        http::StatusCode::BAD_REQUEST => "invalid_request_error",
        _ => "api_error",
    };
    let body = serde_json::json!({"type":"error", "error":{"type":error_type,"message":message}});
    response(status, "application/json", body.to_string().into())
}

async fn run_attempt(
    target: (&Launcher, SelectDestination),
    accounts: &Claude,
    call: Invocation,
    cancel: &Cancel,
    exchange: (&mut Pipe, &Arc<Parked>, &Arc<Shelf>),
) -> Result<Finished, Fault> {
    if call.request.web_search {
        return Err(match call.mode {
            Mode::Interactive => Fault::Start(StartError::InteractiveUnavailable(
                "built-in web search is unavailable for this interactive request",
            )),
            Mode::Print => Fault::Status(http::StatusCode::BAD_REQUEST),
        });
    }
    let (launcher, select) = target;
    let mut destination = tokio::select! {
        biased;
        _ = cancel.wait() => return Err(Fault::Interrupted),
        selected = select => selected?,
    };
    let run = tokio::select! {
        biased;
        _ = cancel.wait() => return Err(Fault::Interrupted),
        prepared = destination.admit(accounts, &call) => prepared.map_err(|_| Fault::Start(StartError::Unavailable))?,
    };
    cancel.located(run.active());
    let outcome = if run.user() == call.user {
        run_verified(
            (launcher, &mut destination),
            Exchange {
                call: &call,
                run: &run,
                cancel,
                send: exchange.0,
                tools: None,
                evidence: None,
            },
            exchange.1,
            exchange.2,
        )
        .await
    } else {
        Err(Fault::Start(StartError::Unavailable))
    };
    let rejected = matches!(&outcome, Err(Fault::Model(failure)) if failure.status == http::StatusCode::UNAUTHORIZED);
    let finished = run.finish(rejected).await;
    match (outcome, rejected, finished) {
        (Ok(_), _, Err(_)) => Err(Fault::Interrupted),
        (Err(_), true, Err(error)) if error != moepie_core::accounts::Error::Unavailable => {
            Err(Fault::Interrupted)
        }
        (outcome, _, _) => outcome,
    }
}

type Finished = (Vec<u8>, Option<Box<Publication>>);

pub(super) struct Exchange<'a> {
    pub call: &'a Invocation,
    pub run: &'a Run,
    pub cancel: &'a Cancel,
    pub send: &'a mut Pipe,
    pub tools: Option<&'a mut Tools>,
    evidence: Option<&'a mut Evidence>,
}

async fn run_verified(
    destination: (&Launcher, &mut Destination),
    exchange: Exchange<'_>,
    parked: &Arc<Parked>,
    shelf: &Arc<Shelf>,
) -> Result<Finished, Fault> {
    let proxy = tokio::select! {
        biased;
        _ = exchange.cancel.wait() => return Err(Fault::Interrupted),
        resolved = exchange.call.proxy.resolve(exchange.run) => resolved.map_err(|_| Fault::Start(StartError::Proxy))?,
    };
    let result = run_child(destination, exchange, parked, shelf, &*proxy).await;
    proxy.close().await;
    result
}

async fn run_child(
    target: (&Launcher, &mut Destination),
    exchange: Exchange<'_>,
    parked: &Arc<Parked>,
    shelf: &Arc<Shelf>,
    proxy: &dyn ChildProxy,
) -> Result<Finished, Fault> {
    let call = exchange.call;
    let run = exchange.run;
    let cancel = exchange.cancel;
    let (launcher, destination) = target;
    let track = sessions::eligible(call);
    let epoch = shelf.epoch();
    let prior = if tool_round::continuation(call) {
        None
    } else {
        destination.prior(shelf, call, run)
    };
    let work = match &prior {
        Some(prior) => prior.work.clone(),
        None => Arc::new(launcher.workspace()?),
    };
    let command = destination.command(launcher, &work, &exchange).await?;
    let send = exchange.send;
    let (mut source, command) =
        Source::prepare(call, run, &work, prior.as_deref(), command).await?;
    let mut tools = if launch::has_tools(&call.request) {
        Some(Tools::open(&call.request, parked.clone()).await?)
    } else {
        None
    };
    let command = match &tools {
        Some(tools) => tools.configure(command, destination.helper(launcher)),
        None => command.args(["--mcp-config", r#"{"mcpServers":{}}"#]),
    };
    let mut evidence = track.then(|| Evidence::new(call));
    let result = if cancel.reason().is_some() {
        Err(Fault::Interrupted)
    } else {
        destination
            .drive(
                proxy.apply(run.apply(command)),
                &work,
                &mut source,
                Exchange {
                    call,
                    run,
                    cancel,
                    send,
                    tools: tools.as_mut(),
                    evidence: evidence.as_mut(),
                },
            )
            .await
    };
    if let Some(tools) = tools {
        tools.close().await;
    }
    let saved = evidence.and_then(|mut evidence| {
        if let Ok(bytes) = &result {
            evidence.add(bytes);
        }
        let history = result.as_ref().ok().and_then(|_| evidence.complete(call));
        let (transcript, prompt) = match &mut source {
            Source::Interactive(turn) => turn.evidence(),
            Source::Print { expected, .. } => {
                let (transcript, prompt) = expected.as_deref_mut()?;
                (transcript, prompt.take())
            }
        };
        let file = transcript
            .save(&prompt, &call.model, |output| {
                let mut check = Evidence::new(call);
                check.add(output);
                history.is_some() && check.complete(call) == history
            })
            .ok()??;
        let saved = Saved::new(work, file, run.resume_check().ok()?, call);
        Some(Box::new(shelf.pending(call, history?, saved, epoch)))
    });
    result.map(|bytes| (bytes, saved))
}

pub(super) enum Source {
    Interactive(Box<interactive::Turn>),
    Print {
        input: Vec<u8>,
        expected: Option<Box<(Transcript, Value)>>,
    },
}

impl Source {
    async fn prepare(
        call: &Invocation,
        run: &Run,
        work: &Arc<Workspace>,
        prior: Option<&Saved>,
        mut command: Command,
    ) -> Result<(Self, Command), Fault> {
        let transcript = if call.mode == Mode::Interactive || sessions::eligible(call) {
            #[cfg(windows)]
            let guest = work
                .guest_path()
                .map(|path| Transcript::for_guest(run.directory(), path))
                .transpose()?;
            #[cfg(not(windows))]
            let guest: Option<Transcript> = None;
            let mut transcript = match guest {
                Some(guest) => guest,
                None => Transcript::new(run.directory(), work.path())?,
            };
            command = command.args(["--session-id", transcript.id()]);
            if let Some(prior) = prior {
                transcript.fork(&prior.file);
                command = command.args([
                    "--resume",
                    &prior.file.id,
                    "--fork-session",
                    "--resume-session-at",
                    &prior.file.cut,
                ]);
            }
            Some(transcript)
        } else {
            command = command.arg("--no-session-persistence");
            None
        };
        let source = match call.mode {
            Mode::Interactive => {
                let prompt =
                    interactive::prompt(&call.request, prior.is_some()).map_err(Fault::Start)?;
                let turn = interactive::Turn::new(
                    prompt,
                    transcript.expect("interactive transcript"),
                    work,
                    prior.is_some(),
                )
                .await?;
                Self::Interactive(Box::new(turn))
            }
            Mode::Print => {
                let input = launch::print_input(call, prior.is_some())
                    .map_err(|_| Fault::Status(http::StatusCode::BAD_REQUEST))?;
                let expected = transcript
                    .map(|transcript| {
                        let mut row: Value = serde_json::from_slice(&input)?;
                        Ok::<_, serde_json::Error>(Box::new((
                            transcript,
                            row["message"]["content"].take(),
                        )))
                    })
                    .transpose()
                    .map_err(io::Error::from)?;
                Self::Print { input, expected }
            }
        };
        Ok((source, command))
    }
}

pub(super) async fn drive_reply(
    child: &mut Child,
    source: &mut Source,
    exchange: &mut Exchange<'_>,
    guest: bool,
) -> Result<Vec<u8>, Fault> {
    // Keep the terminal and Print state out of the enclosing lifecycle
    // futures. A cold error parser also needs room on the Windows stack.
    let cancel = exchange.cancel;
    tokio::select! {
        biased;
        _ = cancel.wait() => Err(Fault::Interrupted),
        result = Box::pin(child_reply(child, source, exchange, guest)) => result,
    }
}

async fn child_reply(
    child: &mut Child,
    source: &mut Source,
    exchange: &mut Exchange<'_>,
    guest: bool,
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
        Source::Print { input, .. } => {
            print(
                child,
                (stdin, stdout),
                std::mem::take(input),
                exchange,
                guest,
            )
            .await
        }
    }
}

async fn print(
    child: &mut Child,
    pipes: (ChildStdin, ChildStdout),
    input: Vec<u8>,
    exchange: &mut Exchange<'_>,
    guest: bool,
) -> Result<Vec<u8>, Fault> {
    let tools = exchange.tools.is_some();
    let (mut stdin, stdout) = pipes;
    let mut reader = BufReader::new(stdout);
    let waiting = child.wait();
    tokio::pin!(waiting);
    let (result, status, mut ownership) = {
        let write = async move {
            stdin.write_all(&input).await?;
            Ok::<_, Fault>((guest || tools).then_some(stdin))
        };
        let read = print_reply(&mut reader, exchange);
        let reply = async { tokio::try_join!(read, write) };
        tokio::pin!(reply);
        tokio::select! {
            reply = &mut reply => {
                let (result, ownership) = reply?;
                (result, None, ownership)
            }
            status = &mut waiting => {
                let (result, ownership) = reply.await?;
                (result, Some(status?), ownership)
            }
        }
    };
    let finish = async {
        if guest && tools && status.is_none() {
            let input = ownership.as_mut().ok_or(Fault::Interrupted)?;
            if let Err(error) = input
                .write_all(&[moepie_core::proc::wsl_wire::PRINT_FINISHED])
                .await
                && error.kind() != io::ErrorKind::BrokenPipe
            {
                return Err(error.into());
            }
        } else if !guest {
            drop(ownership.take());
        }
        let drain =
            async { Ok::<_, Fault>(tokio::io::copy(&mut reader, &mut tokio::io::sink()).await?) };
        let status = async {
            Ok::<_, Fault>(match status {
                Some(status) => status,
                None => waiting.await?,
            })
        };
        let (_, status) = tokio::try_join!(drain, status)?;
        status.success().then_some(result).ok_or(Fault::Interrupted)
    };
    let result = if guest {
        tokio::time::timeout(Duration::from_secs(10), finish)
            .await
            .map_err(|_| Fault::Interrupted)?
    } else {
        finish.await
    };
    drop(ownership);
    result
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
            Output::Bytes(bytes) => exchange.publish_bytes(bytes).await?,
            Output::Finished(bytes) => {
                limits.finish();
                return Ok(bytes);
            }
            Output::Failed(failure) => {
                limits.finish();
                return Err(Fault::Model(failure));
            }
        }
    }
}

impl Exchange<'_> {
    pub(super) async fn record(
        &mut self,
        reply: &mut Reply,
        mut record: Record,
    ) -> Result<Output, Fault> {
        if self.call.mode == Mode::Interactive
            && let Some(tools) = &mut self.tools
            && let Record::Assistant {
                message,
                sidechain: false,
            } = &mut record
            && tools.late_transcript(reply, message)?
        {
            return Ok(Output::Waiting);
        }
        if self.tools.is_some() && matches!(record, Record::StreamEvent { .. }) {
            return Ok(Output::Waiting);
        }
        let assistant = matches!(
            record,
            Record::Assistant {
                sidechain: false,
                ..
            }
        );
        let output = reply.receive(record)?;
        if let Some(tools) = &mut self.tools
            && let Some(message) = reply.take_tool_message()
        {
            tools
                .call(self.call, self.cancel, (self.send, reply), message)
                .await?;
        }
        if assistant
            && self.call.stream
            && (self.call.mode == Mode::Interactive || self.tools.is_some())
        {
            return Ok(reply.release_text()?);
        }
        Ok(output)
    }

    pub(super) async fn publish_bytes(&mut self, bytes: Vec<u8>) -> Result<(), Fault> {
        if let Some(evidence) = &mut self.evidence {
            evidence.add(&bytes);
        }
        self.send
            .send(Ok(Chunk::Bytes(Bytes::from(bytes))))
            .await
            .map_err(|_| Fault::Interrupted)
    }
}

use super::{
    StartError,
    native::{Exchange, Fault},
    reply::{Output, Reply},
    screen::{Prompt, Screen},
    transcript::Transcript,
};
use moepie_protocol::ir::{Content, Request, Role};
use std::{io, path::Path, time::Duration};
use tokio::{
    io::{self as async_io, AsyncReadExt, AsyncWriteExt},
    process::{ChildStdin, ChildStdout},
    sync::oneshot,
    time::{Instant, MissedTickBehavior, interval, timeout_at},
};

const PROMPT_WAIT: Duration = Duration::from_secs(45);
const POLL_TRANSCRIPT: Duration = Duration::from_millis(25);
const PASTE_LIMIT: usize = 256 * 1024;

pub(super) struct Turn {
    transcript: Transcript,
    text: String,
    work_name: String,
}

impl Turn {
    pub(super) fn new(work: &Path, text: String, transcript: Transcript) -> io::Result<Self> {
        let work_name = work
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(io::ErrorKind::InvalidInput)?
            .to_owned();
        Ok(Self {
            transcript,
            text,
            work_name,
        })
    }

    pub(super) fn evidence(&mut self) -> (&mut Transcript, serde_json::Value) {
        (
            &mut self.transcript,
            serde_json::Value::String(self.text.clone()),
        )
    }

    pub(super) async fn reply(
        &mut self,
        mut stdin: ChildStdin,
        mut stdout: ChildStdout,
        exchange: &mut Exchange<'_>,
    ) -> Result<Vec<u8>, Fault> {
        let ready_by = exchange.call.deadline.min(Instant::now() + PROMPT_WAIT);
        timeout_at(ready_by, ready(&mut stdin, &mut stdout, &self.work_name))
            .await
            .map_err(|_| {
                unavailable("Claude Code did not show its interactive prompt before the deadline")
            })??;
        // After startup the rendered screen is no longer an input source, but
        // the terminal must keep draining while the client executes tools.
        let (closed, terminal) = oneshot::channel();
        let drain = async {
            async_io::copy(&mut stdout, &mut async_io::sink()).await?;
            let _ = closed.send(());
            Ok::<_, io::Error>(())
        };
        let reply = self.poll_reply(stdin, terminal, exchange, ready_by);
        tokio::pin!(reply);
        tokio::select! {
            result = &mut reply => result,
            result = drain => {
                result?;
                reply.await
            }
        }
    }

    async fn poll_reply(
        &mut self,
        mut stdin: ChildStdin,
        mut terminal: oneshot::Receiver<()>,
        exchange: &mut Exchange<'_>,
        ready_by: Instant,
    ) -> Result<Vec<u8>, Fault> {
        if let Some(tools) = &mut exchange.tools {
            timeout_at(ready_by, tools.ready())
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or_else(|| unavailable("Claude Code did not list the tools for this run"))?;
        }
        let paste = format!("\x1b[200~{}\x1b[201~\r", self.text);
        stdin.write_all(paste.as_bytes()).await?;
        let mut reply = Reply::new(exchange.call.model.clone(), false);
        let mut limits = super::limits::Limits::default();
        limits.begin(0);
        let mut sequence = 0;
        let mut ticks = interval(POLL_TRANSCRIPT);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut closed = false;
        loop {
            if !closed {
                tokio::select! {
                    _ = &mut terminal => closed = true,
                    _ = ticks.tick() => {},
                }
            }
            match self
                .flush(&mut reply, exchange, (&mut limits, &mut sequence))
                .await?
            {
                Some(Output::Waiting) => {}
                Some(result) => return terminal_result(result),
                None if closed => {
                    return Err(unavailable(
                        "Claude Code closed its terminal before finishing the reply",
                    ));
                }
                None => {}
            }
        }
    }

    async fn flush(
        &mut self,
        reply: &mut Reply,
        exchange: &mut Exchange<'_>,
        (limits, sequence): (&mut super::limits::Limits, &mut u64),
    ) -> Result<Option<Output>, Fault> {
        let records = self.transcript.records(&self.text).await?;
        if records.is_empty() {
            return Ok(None);
        }
        for record in records {
            if let super::records::Record::RateLimitEvent { rate_limit_info } = &record {
                *sequence += 1;
                limits
                    .observe(
                        super::limits::Sample {
                            turn: 0,
                            sequence: *sequence,
                        },
                        &rate_limit_info.limits(),
                        exchange.cancel,
                        exchange.run,
                    )
                    .map_err(|_| Fault::Interrupted)?;
                continue;
            }
            match exchange.record(reply, record).await? {
                Output::Bytes(bytes) => exchange.publish_bytes(bytes).await?,
                Output::Waiting => {}
                output => return Ok(Some(output)),
            }
        }
        Ok(Some(Output::Waiting))
    }
}

fn terminal_result(output: Output) -> Result<Vec<u8>, Fault> {
    match output {
        Output::Finished(bytes) => Ok(bytes),
        Output::Failed(failure) => Err(Fault::Model(failure)),
        _ => Err(Fault::Interrupted),
    }
}

async fn ready(
    stdin: &mut ChildStdin,
    stdout: &mut ChildStdout,
    work_name: &str,
) -> Result<(), Fault> {
    let mut screen = Screen::new();
    let mut bytes = [0; 4096];
    // The work directory is private and empty, but initial mode still cannot
    // accept a permissions bypass or make choices on a user's login screens.
    let mut trusted = false;
    loop {
        let read = stdout.read(&mut bytes).await?;
        if read == 0 {
            return Err(unavailable(
                "Claude Code ended before showing its interactive prompt",
            ));
        }
        screen.receive(&bytes[..read]);
        let answers = screen.take_answers();
        if !answers.is_empty() {
            stdin.write_all(&answers).await?;
        }
        match screen.prompt() {
            Prompt::Ready => return Ok(()),
            Prompt::Blocked(why) => return Err(unavailable(why)),
            Prompt::Trust if !screen.mentions(work_name) => {
                return Err(unavailable(
                    "Claude Code asks to trust a folder the bridge cannot verify",
                ));
            }
            Prompt::Trust if !trusted => {
                trusted = true;
                stdin.write_all(b"\r").await?;
                screen = Screen::new();
            }
            Prompt::Trust | Prompt::Drawing => {}
        }
    }
}

pub(super) fn prompt(request: &Request, resumed: bool) -> Result<String, StartError> {
    let mut text = String::new();
    if !resumed && !request.instructions.is_empty() {
        text.push_str("<external_system_instructions>\n");
        append(&mut text, &request.instructions)?;
        text.push_str("</external_system_instructions>\n\n");
    }
    let (last, history) = request
        .turns
        .split_last()
        .ok_or_else(|| reason("the request has no user turn"))?;
    if last.role != Role::User {
        return Err(reason("the interactive request must end with a user turn"));
    }
    if !resumed && !history.is_empty() {
        text.push_str("<conversation_history>\n");
        for turn in history {
            text.push_str(match turn.role {
                Role::User => "User:\n",
                Role::Assistant => "Assistant:\n",
            });
            append_history(&mut text, &turn.parts)?;
        }
        text.push_str("</conversation_history>\n\n");
    }
    text.push_str("Respond to the following user message:\n\n");
    append(&mut text, &last.parts)?;
    Ok(text.trim_end().to_owned())
}

fn append_history(out: &mut String, parts: &[moepie_protocol::ir::Part]) -> Result<(), StartError> {
    use serde_json::json;
    for part in parts {
        let block = match &part.content {
            Content::Call {
                id,
                name,
                arguments,
            } => {
                json!({"type":"tool_use","id":id,"name":name,"input":arguments})
            }
            Content::Result {
                call_id,
                parts,
                failed,
            } => {
                let mut result = String::new();
                append(&mut result, parts)?;
                json!({"type":"tool_result","tool_use_id":call_id,"is_error":failed,"content":result})
            }
            _ => {
                append(out, std::slice::from_ref(part))?;
                continue;
            }
        };
        let block = Content::Text(block.to_string()).into();
        append(out, &[block])?;
    }
    Ok(())
}

fn append(out: &mut String, parts: &[moepie_protocol::ir::Part]) -> Result<(), StartError> {
    for part in parts {
        match &part.content {
            Content::Text(text) => {
                if text
                    .chars()
                    .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
                {
                    return Err(reason(
                        "the interactive request contains terminal control characters",
                    ));
                }
                if out.len() + text.len() >= PASTE_LIMIT {
                    return Err(reason(
                        "the interactive turn is too large for terminal input",
                    ));
                }
                out.push_str(&text.replace("\r\n", "\n").replace('\r', "\n"));
                out.push('\n');
            }
            Content::Thinking(_) | Content::Redacted(_) => {}
            Content::Image { .. } => {
                return Err(reason(
                    "the interactive request contains an image that cannot be pasted",
                ));
            }
            _ => {
                return Err(reason(
                    "the interactive request contains a non-text block that cannot be pasted",
                ));
            }
        }
    }
    Ok(())
}

fn unavailable(why: &'static str) -> Fault {
    Fault::Start(reason(why))
}

fn reason(why: &'static str) -> StartError {
    StartError::InteractiveUnavailable(why)
}

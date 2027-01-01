use super::{
    StartError, images,
    interactive_ready::ready,
    launch::Workspace,
    native::{Exchange, Fault},
    reply::{Output, Reply},
    transcript::Transcript,
    written,
};
use moepie_protocol::ir::{Content, Part, Request, Role};
use serde_json::{Value, json};
use std::{io, sync::Arc, time::Duration};
use tokio::{
    process::{ChildStdin, ChildStdout},
    sync::{oneshot, watch},
    time::{Instant, MissedTickBehavior, interval, timeout_at},
};

const PROMPT_WAIT: Duration = Duration::from_secs(45);
const POLL_TRANSCRIPT: Duration = Duration::from_millis(25);
const PASTE_LIMIT: usize = 256 * 1024;

pub(super) struct Turn {
    transcript: Transcript,
    prompt: Value,
    files: Option<images::Files>,
    trust: Option<Arc<Workspace>>,
}

impl Turn {
    pub(super) async fn new(
        prompt: Value,
        transcript: Transcript,
        work: &Arc<Workspace>,
        resumed: bool,
    ) -> Result<Self, Fault> {
        let (prompt, files) = images::stage(prompt, work).await?;
        Ok(Self {
            transcript,
            prompt,
            files,
            trust: (!resumed).then(|| Arc::clone(work)),
        })
    }

    pub(super) fn evidence(&mut self) -> (&mut Transcript, Value) {
        (&mut self.transcript, self.prompt.take())
    }

    pub(super) async fn reply(
        &mut self,
        mut stdin: ChildStdin,
        mut stdout: ChildStdout,
        exchange: &mut Exchange<'_>,
    ) -> Result<Vec<u8>, Fault> {
        let ready_by = exchange.call.deadline.min(Instant::now() + PROMPT_WAIT);
        timeout_at(
            ready_by,
            ready(&mut stdin, &mut stdout, self.trust.as_deref()),
        )
        .await
        .map_err(|_| {
            unavailable("Claude Code did not show its interactive prompt before the deadline")
        })??;
        // Keep draining the PTY even while writing a large paste or waiting
        // for tool discovery. Only the transcript can authorize an answer.
        let (shown, seen) = self
            .files
            .as_ref()
            .map(|_| watch::channel(images::Markers::default()))
            .unzip();
        let (closed, terminal) = oneshot::channel();
        let drain = async {
            images::drain(&mut stdout, shown).await?;
            let _ = closed.send(());
            Ok::<_, io::Error>(())
        };
        let reply = async {
            if let Some(tools) = &mut exchange.tools {
                timeout_at(ready_by, tools.ready())
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .ok_or_else(|| {
                        unavailable("Claude Code did not list the tools for this run")
                    })?;
            }
            let paste = timeout_at(
                ready_by,
                images::paste(&mut stdin, &self.prompt, self.files.as_ref(), seen),
            )
            .await
            .map_err(|_| {
                unavailable("Claude Code did not accept the prompt before the deadline")
            })??;
            self.transcript.pasted(paste);
            self.poll_reply(terminal, &mut stdin, exchange).await
        };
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
        mut terminal: oneshot::Receiver<()>,
        stdin: &mut ChildStdin,
        exchange: &mut Exchange<'_>,
    ) -> Result<Vec<u8>, Fault> {
        let mut reply = Reply::new(exchange.call.model.clone(), false)
            .with_correction(exchange.tools.is_some());
        let mut limits = super::limits::Limits::default();
        limits.begin(0);
        let mut sequence = 0;
        let mut ticks = interval(POLL_TRANSCRIPT);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut closed = false;
        let mut verify_correction = false;
        loop {
            if !closed {
                tokio::select! {
                    biased;
                    _ = &mut terminal => closed = true,
                    _ = ticks.tick() => {},
                }
            }
            match self
                .flush(&mut reply, exchange, (&mut limits, &mut sequence))
                .await?
            {
                Some(Output::Waiting) => {}
                Some(Output::Correct) if !closed => {
                    let prompt = Value::String(written::ASK.into());
                    match images::paste(stdin, &prompt, None, None).await {
                        Ok(paste) => {
                            reply.corrected()?;
                            self.prompt = prompt;
                            self.transcript.pasted(paste);
                            verify_correction = true;
                        }
                        Err(Fault::Interrupted) => {
                            return terminal_result(reply.correction_unavailable()?);
                        }
                        Err(error) => return Err(error),
                    }
                }
                Some(Output::Correct) => return terminal_result(reply.correction_unavailable()?),
                Some(result) => return terminal_result(result),
                None if closed => {
                    return Err(unavailable(
                        "Claude Code closed its terminal before finishing the reply",
                    ));
                }
                None => {}
            }
            if !closed
                && (!verify_correction || self.transcript.verified())
                && let Some(tools) = &mut exchange.tools
            {
                tools
                    .before_transcript(exchange.call, exchange.cancel, exchange.send, &mut reply)
                    .await?;
            }
        }
    }

    async fn flush(
        &mut self,
        reply: &mut Reply,
        exchange: &mut Exchange<'_>,
        (limits, sequence): (&mut super::limits::Limits, &mut u64),
    ) -> Result<Option<Output>, Fault> {
        let records = self.transcript.records(&self.prompt).await?;
        if self.transcript.verified()
            && let Some(files) = self.files.take()
        {
            tokio::task::spawn_blocking(move || files.consumed())
                .await
                .map_err(|_| Fault::Interrupted)?;
        }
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

#[derive(Default)]
struct Prompt {
    text: String,
    blocks: Vec<Value>,
    prior_bytes: usize,
    past_tools: bool,
}

impl Prompt {
    fn flush_text(&mut self) {
        if !self.text.is_empty() {
            self.prior_bytes += self.text.len();
            self.blocks
                .push(json!({"type":"text", "text":std::mem::take(&mut self.text)}));
        }
    }

    fn finish(mut self) -> Result<Value, StartError> {
        check_size(self.prior_bytes + self.text.len())?;
        self.text.truncate(self.text.trim_end().len());
        if self.blocks.is_empty() {
            return Ok(Value::String(self.text));
        }
        self.flush_text();
        Ok(Value::Array(self.blocks))
    }
}

pub(super) fn check_size(bytes: usize) -> Result<(), StartError> {
    if bytes > PASTE_LIMIT {
        return Err(reason(
            "the interactive turn is too large for terminal input",
        ));
    }
    Ok(())
}

pub(super) fn prompt(request: &Request, resumed: bool) -> Result<Value, StartError> {
    let mut out = Prompt::default();
    if !resumed && !request.instructions.is_empty() {
        out.text.push_str("<external_system_instructions>\n");
        append(&mut out, &request.instructions)?;
        out.text.push_str("</external_system_instructions>\n\n");
    }
    let (last, history) = request
        .turns
        .split_last()
        .ok_or_else(|| reason("the request has no user turn"))?;
    if last.role != Role::User {
        return Err(reason("the interactive request must end with a user turn"));
    }
    if !resumed && !history.is_empty() {
        out.text.push_str("<conversation_history>\n");
        for turn in history {
            out.text.push_str(match turn.role {
                Role::User => "User:\n",
                Role::Assistant => "Assistant:\n",
            });
            append_history(&mut out, &turn.parts)?;
        }
        out.text.push_str("</conversation_history>\n\n");
    }
    let past_tools = out.past_tools;
    if past_tools {
        out.text.push_str(written::HISTORY_NOTE);
        out.text.push_str("\n\n");
    }
    out.text
        .push_str("Respond to the following user message:\n\n");
    if !resumed
        && last
            .parts
            .iter()
            .any(|part| matches!(part.content, Content::Result { .. }))
    {
        append_history(&mut out, &last.parts)?;
    } else {
        append(&mut out, &last.parts)?;
    }
    if out.past_tools && !past_tools {
        out.text.push_str(written::HISTORY_NOTE);
    }
    out.finish()
}

fn append_history(out: &mut Prompt, parts: &[Part]) -> Result<(), StartError> {
    for part in parts {
        let block = match &part.content {
            Content::Call {
                id,
                name,
                arguments,
            } => {
                out.past_tools = true;
                json!({"type":"tool_use","id":id,"name":name,"input":arguments})
            }
            Content::Result {
                call_id,
                parts,
                failed,
            } => {
                out.past_tools = true;
                let mut result = Prompt::default();
                for part in parts
                    .iter()
                    .filter(|p| !matches!(p.content, Content::Image { .. }))
                {
                    append(&mut result, std::slice::from_ref(part))?;
                }
                let block = json!({"type":"tool_result","tool_use_id":call_id,"is_error":failed,"content":result.text});
                append(out, &[Content::Text(block.to_string()).into()])?;
                // As in Print, keep tool images beside the serialized result.
                for part in parts
                    .iter()
                    .filter(|p| matches!(p.content, Content::Image { .. }))
                {
                    append(out, std::slice::from_ref(part))?;
                }
                continue;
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

fn append(out: &mut Prompt, parts: &[Part]) -> Result<(), StartError> {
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
                check_size(out.prior_bytes + out.text.len() + text.len() + 1)?;
                out.text
                    .push_str(&text.replace("\r\n", "\n").replace('\r', "\n"));
                out.text.push('\n');
            }
            Content::Thinking(_) | Content::Redacted(_) => {}
            Content::Image { url, .. } => {
                out.flush_text();
                out.blocks.push(images::block(url)?);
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

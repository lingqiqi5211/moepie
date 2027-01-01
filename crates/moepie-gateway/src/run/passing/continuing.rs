//! After translated text is visible, a new provider stream can only extend
//! that reply. The body owns every read, delay, admission and final settlement.
mod transcript;
use super::*;
use crate::{
    completion::Completion,
    retry::{
        Fact,
        resume::{End, Resume},
    },
    send::{Backend, SendError},
};
use axum::body::{BodyDataStream, Bytes};
use futures_util::{StreamExt, stream};
use moepie_core::providers::Provider;
use moepie_protocol::{
    quirks::Rules,
    reply::{Error, Translation},
};
use std::{convert::Infallible, sync::Mutex};
use transcript::Transcript;

struct Source {
    stream: BodyDataStream,
    result: Arc<Mutex<Option<hold::Outcome>>>,
}
impl Source {
    fn new(pass: hold::Passing) -> Self {
        let result = Arc::new(Mutex::new(None));
        let slot = result.clone();
        let body = pass.into_body(move |raw| *slot.lock().unwrap() = Some(raw));
        Self {
            stream: body.into_data_stream(),
            result,
        }
    }
    // Hold normally converts JSON to events after a keepalive. A prefill
    // cannot append that answer. Keep its status, usage and error description.
    async fn non_stream(pass: hold::Passing, provider: &Provider) -> (u16, Error, hold::Outcome) {
        let status = pass.status;
        let mut source = Self::new(pass);
        let detail = source
            .stream
            .next()
            .await
            .and_then(Result::ok)
            .filter(|b| b.len() <= 64 << 10)
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        let reason = detail
            .as_ref()
            .and_then(|v| {
                v["error"]["message"]
                    .as_str()
                    .or_else(|| v["error"].as_str())
                    .or_else(|| v["message"].as_str())
            })
            .unwrap_or("unexpected reply");
        let name = crate::diagnostics::provider_name(provider);
        let message = format!("{name} did not stream: {reason}");
        let error = Error::Failed(serde_json::json!({"message":message}).into());
        (status, error, source.finish())
    }
    fn finish(self) -> hold::Outcome {
        drop(self.stream);
        self.result
            .lock()
            .unwrap()
            .take()
            .expect("hold settles on drop")
    }
}

struct Route {
    candidate: Candidate,
    provider: Arc<Provider>,
    upstream: String,
    backend: Backend,
    base: Bytes,
    chat: crate::prepare::ChatShape,
    wire: Protocol,
    vendor: Vendor,
    client: Protocol,
    betas: Vec<String>,
    order: Order,
}
impl Route {
    fn rules(&self) -> Rules<'_> {
        let url = match self.wire {
            Protocol::Chat => self.provider.chat.as_ref(),
            _ => self.provider.anthropic.as_ref(),
        };
        Rules::new(
            url.and_then(|u| u.host_str()).unwrap_or_default(),
            "",
            &self.upstream,
        )
    }

    fn record_send(&self, run: &mut Request, bytes: &[u8]) {
        let sent = tier::sent(&self.backend, self.wire, bytes);
        run.begin(&self.candidate, &self.upstream, bytes.len(), sent);
    }
}

struct Reply {
    run: Option<Request>,
    route: Route,
    edits: Edits,
    source: Option<Source>,
    codec: Translation,
    transcript: Transcript,
    recall: Completion,
    vendor_name: bool,
    raw: Option<hold::Outcome>,
    first: Instant,
    alive: hold::KeepAlive,
    pending: Option<(Resume, Error)>,
    // A cut is not a handoff. Keep the outstanding usage covered even if
    // the body is dropped while waiting to renew the key reservation.
    held: Option<billing::Lease>,
}

pub(super) fn eligible(ready: &Ready<'_>, ask: &Ask<'_>) -> bool {
    let p = &ready.prepared;
    ask.stream
        && !matches!(
            p.backend,
            Backend::Account(crate::codex::dispatch::Attempt::Copilot(..))
        )
        && ready.pass.streaming
        && p.delivery.translated()
        && !p.encoding.known.contains(&Fact::Prefill)
        && match p.delivery.dest {
            Protocol::Messages => true,
            Protocol::Chat => p.encoding.rules.prefill().is_some(),
            _ => false,
        }
}

pub(super) fn open(
    ready: Ready<'_>,
    run: Request,
    lane: &Lane<'_>,
    (ask, vendor_name): (&Ask<'_>, bool),
    mut order: Order,
) -> Response {
    let Ready {
        pass,
        prepared,
        edits,
        vendor,
    } = ready;
    let status = pass.status;
    let p = prepared.delivery;
    let codec =
        crate::translate::continuation(ask, p.dest, (p.tools, p.repairs, p.zen_free), p.provider);
    // The opening response consumed the original receiver. From here the
    // client body owns both the comment channel and the in-flight read.
    let (mut alive, mut comments) = order.comments.reopen();
    if ask.protocol == Protocol::Gemini {
        alive.comments = Default::default();
    }
    order.comments = alive.comments.clone();
    alive.start(ask.protocol, run.started);
    alive.mark_open();
    let route = Route {
        candidate: lane.c.clone(),
        provider: p.provider.clone(),
        upstream: run.row.upstream.clone(),
        backend: prepared.backend,
        base: prepared.body,
        chat: prepared.encoding.chat,
        wire: p.dest,
        vendor,
        client: ask.protocol,
        betas: edits.betas().to_vec(),
        order,
    };
    let reply = Box::new(Reply {
        first: run.attempt,
        alive,
        run: Some(run),
        route,
        edits,
        source: Some(Source::new(pass)),
        codec,
        transcript: Transcript::default(),
        recall: Completion::observing(None, p.dest, true, p.recall),
        vendor_name,
        raw: None,
        pending: None,
        held: None,
    });
    let body = stream::unfold(reply, |mut reply| async move {
        let chunk = reply.next().await?;
        Some((Ok::<_, Infallible>(Bytes::from(chunk)), reply))
    });
    // Keep the pending read alive across comments. Once it yields a terminal
    // frame, the next poll returns EOF even if a timer queued a comment.
    let mut body = Box::pin(body);
    let output = stream::poll_fn(move |cx| {
        use std::task::Poll;
        match body.poll_next_unpin(cx) {
            Poll::Ready(part) => Poll::Ready(part),
            Poll::Pending => match comments.poll_recv(cx) {
                Poll::Ready(Some(bytes)) => Poll::Ready(Some(Ok(bytes))),
                _ => Poll::Pending,
            },
        }
    });
    let response = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/event-stream")
        .header("cache-control", "no-cache")
        .body(Body::from_stream(output))
        .unwrap();
    match p.pending {
        Some(pending) => pending.capture(response, None),
        None => response,
    }
}

impl Reply {
    fn close_source(&mut self) {
        let Some(source) = self.source.take() else {
            return;
        };
        let mut raw = source.finish();
        self.transcript.close_usage(raw.usage);
        if let Some(run) = &mut self.run {
            run.note_served_tier(&raw.tier_served);
        }
        if let Some(first) = self.raw.take() {
            raw.timing = first.timing;
        }
        self.raw = Some(raw);
    }
    fn settle(&mut self, ended: Ended) {
        self.close_source();
        let Some(mut run) = self.run.take() else {
            return;
        };
        if run.provider.is_none() {
            run.provider = self.held.take();
        }
        let mut outcome = self.raw.take().expect("first response observed");
        if self.transcript.retries > 0 {
            // Completion adds the last attempt's offset. Keep the original first-byte clock.
            run.end_detail(match ended {
                Ended::Complete => 200,
                Ended::Disconnected => 499,
                _ => 502,
            });
            run.attempt = self.first;
        }
        outcome.ended = ended;
        outcome.usage = self.transcript.usage;
        outcome.tier_served.clone_from(&run.row.tier_served);
        let served = self.recall.served().unwrap_or_default().to_owned();
        self.recall.finish(ended);
        let r = &self.route;
        let done = std::mem::take(&mut self.edits).completion(run, &r.candidate, r.wire, r.vendor);
        done(outcome, served);
    }
    fn failed(&mut self, error: Error, out: &mut Vec<u8>) {
        // A failed resume can leave the last decoder's tool text pending.
        // Admission may already have settled the request, but the client
        // stream stays writable until the terminal error below.
        self.codec
            .release_filtered(out, |events| self.transcript.filter(events));
        let (_, detail) = crate::diagnostics::failure(error, &self.route.provider, true);
        self.codec
            .failure(out, &serde_json::to_value(detail).expect("error fields"));
        self.settle(Ended::Failed);
    }
    fn cut(&mut self, error: Error, out: &mut Vec<u8>) {
        self.close_source();
        let failure = self.raw.as_ref().and_then(|a| a.failure.as_ref());
        let in_group = self
            .run
            .as_ref()
            .is_some_and(|run| run.plan.scope.starts_with("group/"));
        // A routing group can continue a broken transport, but not an error
        // event. Multiple credentials on a directly named model are not a group.
        let recoverable = !(in_group && matches!(error, Error::Failed(_)))
            && failure.is_none_or(|f| {
                (f.kind == hold::Failed::Cut || !in_group && f.kind == hold::Failed::StreamError)
                    && !matches!(f.effective_status, 400 | 404 | 422)
            });
        let error = if recoverable {
            match self.again(error) {
                Ok(()) => return,
                Err(error) => error,
            }
        } else {
            error
        };
        self.failed(error, out);
    }
    async fn next(&mut self) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        while self.run.is_some() && out.is_empty() {
            if let Some((plan, error)) = self.pending.take() {
                if let Err(error) = self.resume(plan, error).await {
                    self.failed(error, &mut out);
                }
                continue;
            }
            let chunk = self.source.as_mut()?.stream.next().await.transpose();
            // Only content that survives echo suppression and is written to
            // the client moves the quiet deadline. Comments and usage do not.
            let mut delivered = false;
            let mut filter = |events| {
                let events = self.transcript.filter(events);
                delivered |= events.iter().any(|e| {
                    matches!(e,
                    ir::Event::Text(s) | ir::Event::Thinking(s) if !s.is_empty())
                });
                events
            };
            let result = match chunk {
                Ok(bytes) => {
                    self.recall.observe(bytes.as_deref());
                    if self.vendor_name
                        && let Some(name) = self.recall.served()
                    {
                        self.codec.set_model(name);
                        self.vendor_name = false;
                    }
                    self.codec
                        .read_filtered(bytes.as_deref(), &mut out, &mut filter)
                }
                Err(_) => Err(self.codec.interrupted_filtered(&mut out, &mut filter)),
            };
            if delivered && !out.is_empty() {
                self.alive.start(self.route.client, Instant::now());
            }
            if self.codec.complete() {
                self.settle(Ended::Complete);
            } else if let Err(error) = result {
                self.cut(error, &mut out);
            }
        }
        (!out.is_empty()).then_some(out)
    }
    fn denied(&mut self, reply: Response) {
        // No new upstream attempt began. Settle the delivered stream at the
        // admission status, without reporting another provider cut (502).
        let mut run = self.run.take().unwrap();
        run.provider = self.held.take();
        run.attempt = self.first;
        let first = self.raw.as_ref().expect("resuming a delivered stream");
        run.reply_metrics(first.timing, self.transcript.usage);
        // Planning a continuation requires text or thinking, even when the
        // upstream did not report usage. This was never an unserved request.
        run.row.rejected = false;
        run.row.served = self.recall.served().unwrap_or_default().to_owned();
        self.recall.finish(Ended::Failed);
        run.stop(reply, trace::Failure::Http);
    }
    // A refusal before the first event still consumes a continuation. Give
    // a temporary failure the remaining attempt, preserving its own error if
    // admission or the quiet deadline prevents that attempt.
    fn again(&mut self, error: Error) -> Result<(), Error> {
        let r = &self.route;
        let Some(plan) = self.transcript.plan(r.rules(), r.wire, &r.base, &error) else {
            return Err(error);
        };
        // A refused prefill must not release the previous segment's partial echo.
        self.transcript.end(End::Retry);
        self.pending = Some((plan, error));
        Ok(())
    }
    async fn resume(&mut self, plan: Resume, original: Error) -> Result<(), Error> {
        let r = &mut self.route;
        let run = self.run.as_mut().unwrap();
        let c = &r.candidate;
        if r.order.patience.spent(c) {
            return Err(original);
        }
        let alive = &mut self.alive;
        let delay = Duration::from_secs(1 << self.transcript.retries);
        if alive.too_quiet(r.client, Instant::now() + delay) {
            return Err(original);
        }
        let headers = Default::default();
        let ask = Ask {
            socket_caller: None,
            protocol: r.client,
            model: &r.upstream,
            body: &r.base,
            headers: &headers,
            stream: true,
            beta: false,
            input: None,
            purpose: Purpose::Generate,
        };
        run.end_segment(502);
        self.held = run.provider.take();
        if let Err(reply) = patience::Round::backoff(delay).wait(run, &ask, alive).await {
            self.denied(reply);
            return Err(original);
        }
        // With the key renewed, replace the provider hold. Trying to reserve
        // against our own outstanding hold could deny the same stream.
        self.held = None;
        if let Err(reply) = run.admit(c, &ask, &mut r.order).await {
            self.denied(reply);
            return Err(original);
        }
        self.transcript.retries += 1;
        let bytes = Bytes::from(r.chat.apply(plan.body));
        let mut rules = run.rules(
            c,
            r.wire,
            r.vendor,
            wire::HoldTarget {
                ask: &ask,
                last: true,
                translated: true,
            },
        );
        rules.continuation = true;
        if plan.beta {
            r.backend.prefix_api();
        }
        if run.renew(c, &mut r.backend, &bytes).await.is_none() {
            return Err(original);
        }
        r.record_send(run, &bytes);
        let dispatch = run.dispatch(c, rules.first_wait);
        let send = r.backend.send(
            (&run.g, &dispatch),
            &r.provider,
            (bytes.clone(), None),
            (r.wire == Protocol::Messages).then_some(&r.betas[..]),
        );
        let up = r
            .order
            .comments
            .wait(r.client, run.started, true, send)
            .await;
        let transport = matches!(
            &up,
            Err(SendError::Transport | SendError::Timeout | SendError::Connect | SendError::Proxy)
        );
        let mut echo = plan.echo;
        match run.receive(up, rules, alive, (&r.provider, r.client)).await {
            Ok(pass) if pass.streaming => {
                self.codec
                    .restart_upstream(r.rules().repairs(r.wire, &bytes));
                self.recall.restart_stream();
                self.transcript.restart(echo);
                self.source = Some(Source::new(pass));
                Ok(())
            }
            Ok(pass) => {
                let (status, error, outcome) = Source::non_stream(pass, &r.provider).await;
                run.note_served_tier(&outcome.tier_served);
                run.end_segment(status);
                self.transcript.usage = echo.accumulate(outcome.usage);
                self.again(error)
            }
            Err(mut f) => {
                run.failed(&f, false);
                if let Some(usage) = f.usage {
                    self.transcript.usage = echo.accumulate(usage);
                }
                if transport {
                    return self.again(Error::Read);
                }
                self.refused(&mut f, &bytes, original).await
            }
        }
    }
    async fn refused(
        &mut self,
        f: &mut Failure,
        bytes: &[u8],
        original: Error,
    ) -> Result<(), Error> {
        let r = &self.route;
        let run = self.run.as_mut().unwrap();
        let message = String::from_utf8_lossy(&f.body);
        if !f.in_band && matches!(f.status, 400 | 422) && retry::prefill::refused(&message) {
            let sent = retry::Sent {
                body: bytes,
                resuming: true,
                ..Default::default()
            };
            let err = retry::Refusal {
                status: f.status,
                message: &message,
            };
            let decision = retry::Budget::default().decide(route(&r.candidate, r.wire), sent, err);
            if decision.now.contains(&Fact::Prefill) {
                run.note(&r.candidate, r.wire, &[Fact::Prefill]);
            }
            return Err(original);
        }
        // Only use the response already filtered by diagnostics. The raw body
        // above is evidence for the prefill rule, never client-facing text.
        let mut data = match f.reply.take() {
            Some(reply) => axum::body::to_bytes(reply.into_body(), 64 << 10)
                .await
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()),
            None => None,
        }
        .unwrap_or_else(|| serde_json::json!({"message":"upstream request failed"}));
        data["status"] = f.status.into();
        if f.in_band
            && (run.plan.scope.starts_with("group/")
                || crate::diagnostics::stream_detail(&f.body).is_some_and(|event| {
                    event["error"]["code"]
                        .as_str()
                        .or_else(|| event["code"].as_str())
                        .is_some_and(|s| !s.is_empty())
                }))
        {
            return Err(Error::Failed(data.into()));
        }
        self.again(Error::Failed(data.into()))
    }
}
impl Drop for Reply {
    fn drop(&mut self) {
        self.settle(Ended::Disconnected);
    }
}

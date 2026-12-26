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
    send::Backend,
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
}

struct Reply {
    run: Option<Request>,
    route: Route,
    edits: Edits,
    source: Option<Source>,
    codec: Translation,
    transcript: Transcript,
    recall: Completion,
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
    ask: &Ask<'_>,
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
    let (mut alive, comments) = order.comments.reopen();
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
        recall: Completion::new(None, p.dest, true, p.recall),
        raw: None,
        pending: None,
        held: None,
    });
    let body = stream::unfold(reply, |mut reply| async move {
        let chunk = reply.next().await?;
        Some((Ok::<_, Infallible>(Bytes::from(chunk)), reply))
    });
    let comments = stream::unfold(comments, |mut rx| async move {
        Some((Ok::<_, Infallible>(rx.recv().await?), rx))
    });
    let response = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/event-stream")
        .header("cache-control", "no-cache")
        .body(Body::from_stream(stream::select(body, comments)))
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
        if let Some(first) = self.raw.take() {
            raw.timing = first.timing;
        } else {
            self.transcript.usage.update(raw.usage);
        }
        self.raw = Some(raw);
    }
    fn settle(&mut self, ended: Ended) {
        let Some(mut run) = self.run.take() else {
            return;
        };
        self.close_source();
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
        self.recall.finish(ended);
        let r = &self.route;
        let done = std::mem::take(&mut self.edits).completion(run, &r.candidate, r.wire, r.vendor);
        done(outcome);
    }
    fn failed(&mut self, error: Error, out: &mut Vec<u8>) {
        if let Some(event) = self.transcript.end(End::Final) {
            let _ = self.codec.write_events(vec![event], out);
        }
        let (_, detail) = crate::diagnostics::failure(error, &self.route.provider, true);
        self.codec
            .failure(out, &serde_json::to_value(detail).expect("error fields"));
        self.settle(Ended::Failed);
    }
    fn cut(&mut self, error: Error, out: &mut Vec<u8>) {
        self.close_source();
        let r = &self.route;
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
        if recoverable && let Some(plan) = self.transcript.plan(r.rules(), r.wire, &r.base, &error)
        {
            self.pending = Some((plan, error));
        } else {
            self.failed(error, out);
        }
    }
    async fn next(&mut self) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        while self.run.is_some() && out.is_empty() {
            if let Some((plan, error)) = self.pending.take() {
                if !self.resume(plan).await {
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
        let u = self.transcript.usage;
        let count = |n: Option<u64>| n.unwrap_or_default().min(i64::MAX as u64) as i64;
        run.row.input = count(u.input);
        run.row.output = count(u.output);
        run.row.cache_read = count(u.cache_read);
        run.row.cache_write = count(u.cache_write);
        run.row.cache_write_1h = count(u.cache_write_1h);
        run.row.reasoning = count(u.reasoning);
        // Planning a continuation requires text or thinking, even when the
        // upstream did not report usage. This was never an unserved request.
        run.row.rejected = false;
        self.recall.finish(Ended::Failed);
        run.stop(reply, trace::Failure::Http);
    }
    async fn resume(&mut self, plan: Resume) -> bool {
        let r = &mut self.route;
        let run = self.run.as_mut().unwrap();
        let c = &r.candidate;
        if r.order.patience.spent(c) {
            return false;
        }
        let alive = &mut self.alive;
        let delay = Duration::from_secs(1 << self.transcript.retries);
        if alive.too_quiet(r.client, Instant::now() + delay) {
            return false;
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
        run.cut_attempt();
        self.held = run.provider.take();
        if let Err(reply) = patience::Round::backoff(delay).wait(run, &ask, alive).await {
            self.denied(reply);
            return false;
        }
        // With the key renewed, replace the provider hold. Trying to reserve
        // against our own outstanding hold could deny the same stream.
        self.held = None;
        if let Err(reply) = run.admit(c, &ask, &mut r.order).await {
            self.denied(reply);
            return false;
        }
        self.transcript.retries += 1;
        let bytes = Bytes::from(plan.body);
        run.begin(c, &r.upstream, bytes.len());
        let rules = run.rules(
            c,
            r.wire,
            r.vendor,
            wire::HoldTarget {
                ask: &ask,
                last: true,
                translated: true,
            },
        );
        if plan.beta {
            r.backend.prefix_api();
        }
        let up = r
            .order
            .comments
            .wait(
                r.client,
                run.started,
                true,
                r.backend.send(
                    (&run.g, &run.dispatch(c, rules.first_wait)),
                    &r.provider,
                    (bytes.clone(), None),
                    (r.wire == Protocol::Messages).then_some(&r.betas[..]),
                ),
            )
            .await;
        match run.receive(up, rules, alive, (&r.provider, r.client)).await {
            Ok(pass) if pass.streaming => {
                self.codec
                    .restart_upstream(r.rules().repairs(r.wire, &bytes));
                self.transcript.restart(plan.echo);
                self.source = Some(Source::new(pass));
                true
            }
            Err(f) => {
                // The downstream reply still ends at the original cut. Close
                // this attempt independently and charge its own snapshot once.
                run.failed(&f, false);
                if let Some(usage) = f.usage {
                    let mut echo = plan.echo;
                    self.transcript.usage = echo.accumulate(usage);
                }
                let dest = route(c, r.wire);
                let sent = retry::Sent {
                    body: &bytes,
                    resuming: true,
                    ..Default::default()
                };
                let err = retry::Refusal {
                    status: f.status,
                    message: &String::from_utf8_lossy(&f.body),
                };
                let decision = retry::Budget::default().decide(dest, sent, err);
                if decision.now.contains(&Fact::Prefill) {
                    run.note(c, r.wire, &[Fact::Prefill]);
                }
                false
            }
            _ => false,
        }
    }
}
impl Drop for Reply {
    fn drop(&mut self) {
        self.settle(Ended::Disconnected);
    }
}

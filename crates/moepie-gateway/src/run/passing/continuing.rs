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
    pending: Option<(Resume, Error)>,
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
    order: Order,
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
        run: Some(run),
        route,
        edits,
        source: Some(Source::new(pass)),
        codec,
        transcript: Transcript::default(),
        recall: Completion::new(None, p.dest, true, p.recall),
        raw: None,
        pending: None,
    });
    let body = stream::unfold(reply, |mut reply| async move {
        let chunk = reply.next().await?;
        Some((Ok::<_, Infallible>(chunk), reply))
    });
    let response = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/event-stream")
        .header("cache-control", "no-cache")
        .body(Body::from_stream(body))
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
        let recoverable = self
            .raw
            .as_ref()
            .and_then(|a| a.failure.as_ref())
            .is_none_or(|f| {
                matches!(f.kind, hold::Failed::Cut | hold::Failed::StreamError)
                    && !matches!(f.effective_status, 400 | 404 | 422)
            });
        if recoverable && let Some(plan) = self.transcript.plan(r.rules(), r.wire, &r.base, &error)
        {
            self.pending = Some((plan, error));
            if r.client != Protocol::Gemini {
                out.extend_from_slice(b": keepalive\n\n");
            }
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
            let result = match chunk {
                Ok(bytes) => {
                    self.recall.observe(bytes.as_deref());
                    self.codec
                        .read_filtered(bytes.as_deref(), &mut out, |events| {
                            self.transcript.filter(events)
                        })
                }
                Err(_) => Err(self
                    .codec
                    .interrupted_filtered(&mut out, |events| self.transcript.filter(events))),
            };
            if self.codec.complete() {
                self.settle(Ended::Complete);
            } else if let Err(error) = result {
                self.cut(error, &mut out);
            }
        }
        (!out.is_empty()).then_some(out)
    }
    async fn resume(&mut self, plan: Resume) -> bool {
        let r = &mut self.route;
        let run = self.run.as_mut().unwrap();
        let c = &r.candidate;
        if r.order.patience.spent(c) {
            return false;
        }
        let mut alive = hold::KeepAlive::default();
        alive.mark_open();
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
        if patience::Round::backoff(delay)
            .wait(run, &ask, &mut alive)
            .await
            .is_err()
            || run.admit(c, &ask, &mut r.order).await.is_err()
        {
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
            .backend
            .send(
                (&run.g, &run.dispatch(c, rules.first_wait)),
                &r.provider,
                (bytes.clone(), None),
                (r.wire == Protocol::Messages).then_some(&r.betas[..]),
            )
            .await;
        match run
            .receive(up, rules, &mut alive, (&r.provider, r.client))
            .await
        {
            Ok(pass) if pass.streaming => {
                self.codec
                    .restart_upstream(r.rules().repairs(r.wire, &bytes));
                self.transcript.restart(plan.echo);
                self.source = Some(Source::new(pass));
                true
            }
            Err(f) => {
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

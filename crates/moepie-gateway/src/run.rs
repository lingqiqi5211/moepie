//! A single request owns its pinned generation, reservations and completion.
pub(crate) mod billing;
mod compact;
mod order;
mod outcome;
mod patience;
mod planning;
mod stream;
pub(super) use stream::opening;
mod record;
mod wire;
use crate::{
    Gateway,
    chat::{Ask, Purpose},
    history::Pending,
    hold::{self, Ended, Held},
    live::Frame,
    plan::{self, Candidate, Credential, Plan, Readings},
    session::Session,
    trace::{self, ResultInfo},
};
use axum::{
    body::Body,
    http::{
        StatusCode,
        header::{CONTENT_TYPE, RETRY_AFTER},
    },
    response::Response,
};
use futures_util::future::BoxFuture;
use moepie_core::{
    clock::Timestamp,
    outage::{self, Reason, Vendor},
    routes::admission::Permit,
};
use moepie_protocol::{
    Protocol,
    ir::{self, Usage},
};
use order::Order;
use outcome::Failure;
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

struct Request {
    g: Gateway,
    frame: Arc<Frame>,
    session: Session,
    ir: ir::Request,
    agent: String,
    readings: Readings,
    plan: Plan,
    trace: Option<trace::Request>,
    budget_model: String,
    key: Option<billing::Lease>,
    provider: Option<billing::Lease>,
    paid: Option<record::Paid>,
    settled: bool,
    permit: Option<Permit>,
    row: moepie_core::usage::Record,
    started: Instant,
    attempt: Instant,
    current: Option<Candidate>,
}

pub(super) fn serve<'a>(
    g: Gateway,
    frame: Arc<Frame>,
    ask: Ask<'a>,
    pending: Option<Pending>,
    alive: hold::KeepAlive,
) -> BoxFuture<'a, Response> {
    Box::pin(async move {
        let mut call = Request::new(g, frame, &ask);
        if let Some(looped) = crate::tool_loop::detect(
            ask.protocol,
            ask.body,
            !call.frame.generation.settings.no_loop_guard,
        ) {
            let time = call.now().as_second().max(0) as u64;
            let reply = match looped.answer(ask.protocol, ask.model, ask.stream, time) {
                Ok(bytes) => Response::builder()
                    .header(
                        CONTENT_TYPE,
                        if ask.stream {
                            "text/event-stream"
                        } else {
                            "application/json"
                        },
                    )
                    .body(Body::from(bytes))
                    .unwrap(),
                Err(_) => crate::failure(
                    StatusCode::BAD_GATEWAY,
                    "cannot stop tool loop",
                    ask.protocol,
                ),
            };
            return call.stop(reply, trace::Failure::Looped);
        }
        if let Err(e) = call.select(&ask).await {
            if ask.purpose == Purpose::Count && e.status == 404 {
                return call.counted(crate::messages::estimate(ask.input.unwrap()));
            }
            let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
            let message = if call.g.identity.as_ref().is_some_and(|id| id.restricted())
                && matches!(e.status, 403 | 429 | 503)
            {
                "no permitted route available".into()
            } else {
                e.message
            };
            let reply = crate::diagnostics::reject(
                status,
                crate::ErrorDetail {
                    message,
                    kind: crate::error_kind(status).into(),
                    param: None,
                    code: None,
                },
                e.retry_after.map(Into::into),
                ask.protocol,
            );
            return call.stop(reply, trace::Failure::NoRoute);
        }
        call.attempts(ask, pending, alive).await
    })
}
impl Request {
    fn now(&self) -> Timestamp {
        self.g.services().clock.now()
    }
    fn entry(&self, c: &Candidate) -> Option<&moepie_core::catalog::Entry> {
        self.frame
            .generation
            .groups
            .lookup(&format!("{}/{}", c.provider.id, c.row.member.model))
    }
    async fn receive(
        &self,
        result: Result<reqwest::Response, crate::send::SendError>,
        rules: hold::HoldRules,
        alive: &mut hold::KeepAlive,
        client: (&moepie_core::providers::Provider, Protocol),
    ) -> Result<hold::Passing, Failure> {
        let (provider, protocol) = client;
        Err(match result {
            Err(crate::send::SendError::Timeout) if rules.first_wait.is_some() => {
                let mut f = Failure::transport(crate::send::SendError::Timeout, protocol);
                f.reason = Reason::Slow;
                f
            }
            Err(err) => Failure::transport(err, protocol),
            Ok(r) if r.status().is_redirection() => Failure::redirect(protocol),
            Ok(r) => match hold::hold(r, rules, alive).await {
                Held::Ready(pass) => return Ok(pass),
                Held::Failed(f) => self.failure(*f, provider, protocol),
            },
        })
    }
    async fn attempts(
        mut self,
        ask: Ask<'_>,
        pending: Option<Pending>,
        mut alive: hold::KeepAlive,
    ) -> Response {
        let mut order = Order::new(&self);
        let mut last = None;
        let mut local = None;
        let mut patience = patience::Patience::default();
        let mut scheduled = None;
        loop {
            let Some(c) = order.next(&mut self) else {
                let Some(round) = scheduled
                    .take()
                    .or_else(|| patience.next(&alive, ask.protocol))
                else {
                    break;
                };
                match round.wait(&mut self, &ask, &mut alive).await {
                    Ok(lanes) => order.resume(lanes),
                    Err(reply) => return self.stop(reply, trace::Failure::Http),
                }
                continue;
            };
            if let Err(reply) = self.admit(&c, &ask, &mut order).await {
                self.skip(&c, trace::Skip::Budget);
                local.get_or_insert(reply);
                continue;
            }
            let Some(model) = self.model(&c) else {
                self.skip(&c, trace::Skip::Unavailable);
                self.release();
                continue;
            };
            if ask.purpose == Purpose::Count {
                let dispatch = self.dispatch(&c, None);
                let reply = crate::messages::count_on(&self.g, &ask, &model, &dispatch).await;
                if reply.status().is_success() {
                    return self.counted(reply);
                }
                self.release();
                last = Some(reply);
                continue;
            }
            let prepared = match self.prepare(&model, &ask, &c, pending.clone()) {
                Ok(p) => p,
                Err(reply) => {
                    self.release();
                    local = Some(*reply);
                    continue;
                }
            };
            let dest = prepared.delivery.dest;
            let target = prepared.backend.url();
            let vendor = Vendor::from_host(target.host_str().unwrap_or_default());
            self.begin(&c, &model.upstream, prepared.body.len());
            let rules = self.rules(&c, dest, vendor, (&ask, order.final_lane(&c)));
            let up = prepared
                .backend
                .send(
                    (&self.g, &self.dispatch(&c, rules.first_wait)),
                    &model.provider,
                    prepared.body,
                    prepared.delta,
                )
                .await;
            let problem = match self
                .receive(up, rules, &mut alive, (&model.provider, ask.protocol))
                .await
            {
                Ok(pass) => {
                    let name = self.outward(&model, &ask);
                    return crate::deliver::finish(
                        pass,
                        prepared.delivery,
                        &Ask {
                            model: &name,
                            ..ask
                        },
                        self.completion(vendor),
                    )
                    .await;
                }
                Err(f) => f,
            };
            let mut failure = self.classify_failure(&c, vendor, problem, &mut order);
            if failure.reason == Reason::Region
                && let Some(pool) = &self.frame.network
            {
                pool.retire(&target, wire::proxy(&c));
            }
            let mut retry = order.failed(&self, &c, &failure);
            if !failure.quota() || last.is_none() {
                last = Some(failure.reply.take().unwrap());
            }
            retry |= order.resort(&self, &failure, &mut last);
            if ask.purpose == Purpose::Generate {
                patience.note(&self, &c, &failure, !retry);
            }
            if !retry && order.last() {
                scheduled = patience.next(&alive, ask.protocol);
                retry = scheduled.is_some();
            }
            self.failed(&failure, retry);
            if retry
                && failure.repeat
                && let Some(delay) = failure.delay
                && let Err(reply) = patience::Round::backoff(delay)
                    .wait(&mut self, &ask, &mut alive)
                    .await
            {
                return self.stop(reply, trace::Failure::Http);
            }
            if !retry {
                break;
            }
        }
        let reply = order.result(last.or(local), ask.protocol, self.now());
        if ask.purpose == Purpose::Count {
            return self.counted(reply);
        }
        self.stop(reply, trace::Failure::Http)
    }
}

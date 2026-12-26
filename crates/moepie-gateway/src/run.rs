//! A single request owns its pinned generation, reservations and completion.
pub(crate) mod billing;
mod order;
mod outcome;
mod planning;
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
    key: Option<billing::Lease>,
    provider: Option<billing::Lease>,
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
            let message = if call.g.identity.is_some() && matches!(e.status, 403 | 429 | 503) {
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
        call.attempts(ask, pending).await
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
    async fn attempts(mut self, ask: Ask<'_>, pending: Option<Pending>) -> Response {
        let mut order = Order::new(&self);
        let mut last = None;
        let mut alive = hold::KeepAlive::default();
        while let Some(c) = order.next(&mut self) {
            if let Err(reply) = self.admit(&c, &ask).await {
                self.skip(&c, trace::Skip::Budget);
                if last.is_none() {
                    last = Some(reply);
                }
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
                    last = Some(*reply);
                    continue;
                }
            };
            let dest = prepared.delivery.dest;
            let target = prepared.backend.url();
            let vendor = Vendor::from_host(target.host_str().unwrap_or_default());
            self.begin(&c, &model.upstream, prepared.body.len());
            let rules = self.rules(&c, dest, vendor, (ask.stream, order.last()));
            let up = prepared
                .backend
                .send(
                    (&self.g, &self.dispatch(&c, rules.first_wait)),
                    &model.provider,
                    prepared.body,
                    prepared.delta,
                )
                .await;
            let problem = match up {
                Err(crate::send::SendError::Timeout) if rules.first_wait.is_some() => {
                    let mut f = Failure::transport(crate::send::SendError::Timeout, ask.protocol);
                    f.reason = Reason::Slow;
                    f
                }
                Err(err) => Failure::transport(err, ask.protocol),
                Ok(r) if r.status().is_redirection() => Failure::redirect(ask.protocol),
                Ok(r) => match hold::hold(r, rules, &mut alive).await {
                    Held::Ready(pass) => {
                        let name = self.outward(&model, &ask);
                        return crate::deliver::finish(
                            pass,
                            prepared.delivery,
                            &Ask {
                                model: &name,
                                ..ask
                            },
                            self.completion(),
                        )
                        .await;
                    }
                    Held::Failed(f) => self.failure(*f, &model.provider, ask.protocol),
                },
            };
            let mut failure = self.classify_failure(&c, vendor, problem, &mut order);
            if failure.reason == Reason::Region
                && let Some(pool) = &self.frame.network
            {
                pool.retire(&target, wire::proxy(&c));
            }
            let retry = order.failed(&self, &c, &failure);
            self.failed(&failure, retry);
            if !failure.quota() || last.is_none() {
                last = Some(failure.reply.take().unwrap());
            }
            if !retry {
                break;
            }
        }
        // Exhaustion is the patience/replan boundary. A committed, quiet stream
        // must pass its silence check before waiting (5d-5b).
        let reply = last.unwrap_or_else(|| order.exhausted(ask.protocol, self.now()));
        if ask.purpose == Purpose::Count {
            return self.counted(reply);
        }
        self.stop(reply, trace::Failure::Http)
    }
}

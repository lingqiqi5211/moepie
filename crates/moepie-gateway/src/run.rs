//! A single request owns its pinned generation, reservations and completion.
mod account;
pub(crate) mod billing;
mod checkpoint;
mod claude;
mod compact;
mod direct;
pub(crate) mod offline;
mod order;
mod outcome;
mod passing;
mod patience;
pub(crate) mod peer;
mod planning;
mod relay;
mod reset;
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
    text_only: moepie_protocol::request::TextOnly,
    ir: ir::Request,
    agent: String,
    account: account::Scope,
    readings: Readings,
    plan: Plan,
    trace: Option<trace::Request>,
    budget_model: String,
    key: Option<billing::Lease>,
    provider: Option<billing::Lease>,
    paid: Option<record::Paid>,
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
        let cap = frame.generation.settings.retry_after_cap;
        let clock = g.services().clock.clone();
        let protocol = ask.protocol;
        let mut reply = run(g, frame, ask, pending, alive).await;
        let now = clock.now();
        // Classification and the ledger must see the actual reset, even when
        // the client is asked to come back sooner.
        if reply.status().as_u16() >= 400
            && let Some(limit) = cap.and_then(|n| u32::try_from(n).ok())
        {
            outage::cap_retry_after(reply.headers_mut(), limit, now);
        }
        reset::finish(reply, protocol, now).await
    })
}

async fn run(
    g: Gateway,
    frame: Arc<Frame>,
    ask: Ask<'_>,
    pending: Option<Pending>,
    alive: hold::KeepAlive,
) -> Response {
    if g.returning() {
        return peer::looped(ask.protocol);
    }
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
    if let Err(reply) = call.select(&ask).await {
        if ask.purpose == Purpose::Count && reply.status() == StatusCode::NOT_FOUND {
            return call.counted(crate::messages::estimate(ask.input.unwrap()));
        }
        return call.stop(reply, trace::Failure::NoRoute);
    }
    if ask.purpose == Purpose::Count {
        return call.count(ask).await;
    }
    if let Some(summary) = call.account.compact.summary.take() {
        return call.summary(ask, summary).await;
    }
    // Keep the retry state out of the enclosing request future. In debug builds
    // nesting both can exhaust the default Windows stack before a child starts.
    Box::pin(call.attempts(ask, pending, alive)).await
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
    ) -> Result<hold::Passing, Box<Failure>> {
        let (provider, protocol) = client;
        Err(Box::new(match result {
            Err(crate::send::SendError::Timeout) if rules.first_wait.is_some() => {
                let mut f = Failure::transport(crate::send::SendError::Timeout, protocol);
                f.reason = Reason::Slow;
                f
            }
            Err(err @ crate::send::SendError::Connect) => {
                let mut f = Failure::transport(err, protocol);
                if self
                    .g
                    .listener
                    .health
                    .offline(&self.frame, &provider.id)
                    .await
                {
                    f.reason = Reason::Offline;
                }
                f
            }
            Err(err) => Failure::transport(err, protocol),
            Ok(r) if r.status().is_redirection() => Failure::redirect(protocol),
            Ok(mut r) => {
                let status = r.status().as_u16();
                let feedback = r.extensions_mut().remove::<crate::plugins::Feedback>();
                let advice = r
                    .extensions()
                    .get::<moepie_core::plugins::rpc::Advice>()
                    .copied();
                match hold::hold(r, rules, alive).await {
                    Held::Ready(pass) => return Ok(pass),
                    Held::Failed(f) => {
                        let mut failure = self.failure(*f, provider, protocol);
                        crate::plugins::finish_sign_in(feedback, status, &failure.body);
                        if let Some(advice) = advice {
                            failure.apply_plugin_advice(advice, status);
                        }
                        failure
                    }
                }
            }
        }))
    }
    fn start_order(&self, ask: &Ask<'_>, alive: &mut hold::KeepAlive) -> Order {
        let mut order = Order::new(self);
        if ask.stream {
            alive.start(ask.protocol, self.started);
            order.comments = alive.comments.clone();
        } else {
            alive.comments = Default::default();
        }
        order
    }

    async fn admit_model(
        &mut self,
        c: &Candidate,
        ask: &Ask<'_>,
        order: &mut Order,
        local: &mut Option<Response>,
    ) -> Option<moepie_core::providers::Model> {
        // A queued request can commit its headers before it is sent.
        let model = self.model(c);
        order.comments.note(|headers| {
            if let Some(model) = &model {
                Self::member_headers(model, headers);
            }
        });
        if let Err(reply) = self.admit(c, ask, order).await {
            self.skip(c, trace::Skip::Budget);
            order.expand(c);
            local.get_or_insert(reply);
            return None;
        }
        if model.is_none() {
            self.skip(c, trace::Skip::Unavailable);
            order.expand(c);
            self.release();
        }
        model
    }

    fn remember_reply(
        failure: &mut Failure,
        last: &mut Option<Response>,
        model: &moepie_core::providers::Model,
    ) {
        if !failure.quota() || last.is_none() {
            let mut reply = failure.reply.take().unwrap();
            Self::member_headers(model, reply.headers_mut());
            *last = Some(reply);
        }
    }

    async fn terminal_failure(
        mut self,
        mut failure: Failure,
        ask: &Ask<'_>,
        model: &moepie_core::providers::Model,
    ) -> Response {
        let mut reply = failure.reply.take().expect("terminal failure has a reply");
        Self::member_headers(model, reply.headers_mut());
        self.failed(&failure, false);
        stream::final_error(ask, self.stop(reply, trace::Failure::Http)).await
    }

    async fn wait_to_retry(
        &mut self,
        failure: Failure,
        ask: &Ask<'_>,
        alive: &mut hold::KeepAlive,
    ) -> Result<(), Response> {
        if failure.repeat
            && let Some(delay) = failure.delay
        {
            patience::Round::backoff(delay)
                .wait(self, ask, alive)
                .await?;
        }
        Ok(())
    }

    fn stop_full(mut self, protocol: Protocol) -> Response {
        let (status, message) = crate::body::Error::Full.detail();
        self.provider = None;
        self.stop(
            crate::failure(status, message, protocol),
            trace::Failure::Http,
        )
    }

    async fn attempts(
        mut self,
        ask: Ask<'_>,
        pending: Option<Pending>,
        mut alive: hold::KeepAlive,
    ) -> Response {
        let mut order = self.start_order(&ask, &mut alive);
        let mut last = None;
        let mut local = None;
        let mut scheduled = None;
        loop {
            let Some(c) = order.next(&mut self) else {
                let Some(round) = scheduled
                    .take()
                    .or_else(|| order.patience.next(&alive, ask.protocol))
                else {
                    if order.resort(&self, &mut last) {
                        continue;
                    }
                    break;
                };
                match round.wait(&mut self, &ask, &mut alive).await {
                    Ok(lanes) => order.resume(lanes),
                    Err(reply) => return self.stop(reply, trace::Failure::Http),
                }
                continue;
            };
            if self.g.full_trail(&c) {
                return self.stop(peer::looped(ask.protocol), trace::Failure::Looped);
            }
            let Some(model) = self.admit_model(&c, &ask, &mut order, &mut local).await else {
                continue;
            };
            let prepared = match self
                .prepare_attempt(&model, &ask, &c, pending.clone())
                .await
            {
                Ok(p) => p,
                Err(reply) => {
                    self.release();
                    if reply.status() != StatusCode::BAD_REQUEST {
                        order.expand(&c);
                    }
                    local = Some(*reply);
                    continue;
                }
            };
            use passing::{Lane, ResultOf};
            let lane = Lane { c: &c, ask: &ask };
            let mut failure = match self
                .exchange(lane, &model, prepared, (&mut order, &mut alive))
                .await
            {
                ResultOf::Ready(ready) => return ready.deliver(self, &lane, &model, order).await,
                ResultOf::Checked(reply, vendor, edits, dest) => {
                    let mut response = self.deliver_compact(*reply, &c, (vendor, edits, dest));
                    Self::member_headers(&model, response.headers_mut());
                    return response;
                }
                ResultOf::Skip(reply) => {
                    order.expand(&c);
                    local.get_or_insert(reply);
                    continue;
                }
                ResultOf::Full => return self.stop_full(ask.protocol),
                ResultOf::Looped => {
                    return self.stop(peer::looped(ask.protocol), trace::Failure::Looped);
                }
                ResultOf::Terminal(f) => return self.terminal_failure(*f, &ask, &model).await,
                ResultOf::Failed(f) => *f,
            };
            if self.plan.test_off {
                Self::remember_reply(&mut failure, &mut last, &model);
                self.failed(&failure, false);
                break;
            }
            let mut retry = order.failed(&self, &c, &failure);
            Self::remember_reply(&mut failure, &mut last, &model);
            if ask.purpose == Purpose::Generate {
                order.patience.note(&self, &c, &failure, !retry);
            }
            if !retry && order.last() {
                scheduled = order.patience.next(&alive, ask.protocol);
                retry = scheduled.is_some() || order.resort(&self, &mut last);
            }
            self.failed(&failure, retry);
            if !retry {
                break;
            }
            if let Err(reply) = self.wait_to_retry(failure, &ask, &mut alive).await {
                return self.stop(reply, trace::Failure::Http);
            }
        }
        let reply = order.result(last.or(local), ask.protocol, &self);
        stream::final_error(&ask, self.stop(reply, trace::Failure::Http)).await
    }
}

use super::*;
use moepie_core::{clock::TimeZone, usage::Record};
pub(super) struct Paid {
    ticket: billing::Lease,
    usage: Usage,
    status: u16,
    elapsed: Duration,
}
fn lane(c: &Candidate) -> trace::Lane {
    let mut l = trace::Lane::new(&c.provider.id, &c.row.member.model, &c.row.key)
        .weighed(&c.row.seat, (0., 0., ""));
    l.rank = c.place;
    l.effort = c.row.member.effort.clone();
    l
}
// Protocol input includes reads and fills. The ledger prices these separately.
// An hourly fill is already part of write. Subtract before narrowing to i64.
fn uncached(input: u64, read: u64, write: u64) -> u64 {
    input.saturating_sub(read).saturating_sub(write)
}
fn tokens(trace: &mut trace::Request, row: &mut Record, u: Usage) {
    let count = |n: u64| n.min(i64::MAX as u64) as i64;
    let own = ir::Deferred {
        input: u.input.unwrap_or_default(),
        output: u.output.unwrap_or_default(),
        cache_read: u.cache_read.unwrap_or_default(),
        cache_write: u.cache_write.unwrap_or_default(),
    };
    let previous = u.deferred.unwrap_or_default();
    let input = |v: ir::Deferred| uncached(v.input, v.cache_read, v.cache_write);
    let mut tiers = Vec::new();
    let mut append = |v: ir::Deferred, reasoning: i64, cache_unknown: bool| {
        tiers.push(trace::RouteUsage {
            provider: row.provider.clone(),
            model: row.model.clone(),
            input: count(input(v)),
            output: count(v.output),
            cache_read: count(v.cache_read),
            cache_write: count(v.cache_write),
            reasoning,
            cache_unknown,
        });
    };
    if previous != ir::Deferred::default() {
        append(previous, 0, false);
    }
    row.reasoning = count(u.reasoning.unwrap_or_default());
    if input(own) != 0 || own.output != 0 {
        append(own, row.reasoning, u.cache_not_counted());
    }
    trace.priced(tiers, row.handed_on);
    // Each prompt has its own cache counters. Bill the sum once. The current
    // prompt alone is still used by affinity, translation and context checks.
    row.input = count(input(own).saturating_add(input(previous)));
    row.output = count(own.output.saturating_add(previous.output));
    row.cache_read = count(own.cache_read.saturating_add(previous.cache_read));
    row.cache_write = count(own.cache_write.saturating_add(previous.cache_write));
    row.cache_write_1h = count(u.cache_write_1h.unwrap_or_default());
    row.cache_unknown = u.cache_unknown && row.cache_read == 0 && row.cache_write == 0;
}
impl Request {
    pub(super) fn new(g: Gateway, frame: Arc<Frame>, ask: &Ask<'_>) -> Self {
        let started = Instant::now();
        let mut row = Record::start(g.services().clock.now(), &TimeZone::UTC);
        let ir = moepie_protocol::request::for_routing(ask.protocol, ask.body).unwrap_or_default();
        let session = Session::identify(ask.headers, ask.body, &ir);
        let agent = if ask.purpose == Purpose::Classify {
            crate::classify::ROUTER_AGENT
        } else {
            g.caller.as_ref()
        }
        .to_owned();
        if let Some(id) = &g.identity {
            row.caller_key_id = id.key_id.clone();
            row.caller_key_name = id.key_name.clone();
            if let Some(i) = &id.issuer {
                row.caller_issuer_id = i.key_id.clone();
            }
        }
        row.requested = ask.model.into();
        row.model = ask.model.into();
        row.kind = session.kind.clone();
        row.session = session.id.clone();
        row.subagent = session.agent.clone().unwrap_or_default();
        row.parent_agent = session.parent_agent.clone().unwrap_or_default();
        row.plain_bytes = ask.body.len() as i64;
        row.agent = agent.clone();
        row.socket = ask.socket_caller.is_some();
        row.tier_asked = tier::wire(ask.protocol, ask.body);
        row.effort = ir.effort.clone().unwrap_or_default();
        let trace = g.trace().begin(trace::Start {
            agent: &agent,
            key_id: &row.caller_key_id,
            session: &session.id,
            model: ask.model,
            kind: &session.kind,
            effort: &row.effort,
            tier: &row.tier_asked,
            folder: &plan::work_dir(&ir),
        });
        row.route_id = trace.id() as i64;
        Self {
            g,
            frame,
            session,
            text_only: moepie_protocol::request::text_only(ask.protocol, ask.body),
            ir,
            protocol: ask.protocol,
            agent,
            row,
            started,
            attempt: started,
            trace: Some(trace),
            budget_model: String::new(),
            key: None,
            provider: None,
            paid: None,
            current: None,
            permit: None,
            account: Default::default(),
            readings: Default::default(),
            plan: Default::default(),
        }
    }
    pub(super) fn routed(&mut self) {
        let p = &self.plan;
        let left = p
            .left
            .iter()
            .map(|l| {
                let mut row = trace::Lane::new(&l.provider, &l.model, &l.key);
                row.skip = Some(trace::Lane::reason(l.reason));
                row
            })
            .collect();
        self.trace.as_mut().unwrap().routed(trace::Plan {
            group: p.scope.strip_prefix("group/").unwrap_or_default().into(),
            rule: p.rules.first().map_or(0, |r| r.decision.hit.number),
            order: p.order.iter().map(lane).collect(),
            left,
        });
    }
    pub(super) fn skip(&mut self, c: &Candidate, why: trace::Skip) {
        self.trace.as_mut().unwrap().skip(lane(c), why);
    }
    pub(super) fn begin(&mut self, c: &Candidate, upstream: &str, bytes: usize, tier: String) {
        self.hand_over();
        // A new send keeps the full history for the final call.
        self.row.handed_on = false;
        self.row.tier_sent = tier;
        self.row.tier_served.clear();
        self.current = Some(c.clone());
        self.row.tries += 1;
        self.row.attempts.push(moepie_core::usage::Attempt {
            id: format!("{}-{}", self.row.route_id, self.row.tries),
            provider_id: c.provider.id.clone(),
            model: c.row.member.model.clone(),
            started_at: self.now().to_string(),
            status: None,
            elapsed_ms: 0,
            tier_sent: self.row.tier_sent.clone(),
            tier_served: String::new(),
        });
        self.row.up_bytes = bytes as i64;
        self.row.provider = c.provider.id.clone();
        self.row.served.clear();
        self.row.model.clone_from(&c.row.member.model);
        self.row.upstream = upstream.into();
        self.row.provider_key_id.clear();
        self.row.provider_key_name.clear();
        self.row.provider_account.clear();
        match &c.credential {
            Credential::Key(k) => {
                self.row.provider_key_id = k.id.clone();
                self.row.provider_key_name = k.label.clone().unwrap_or_default();
            }
            Credential::Account { user, .. } => self.row.provider_account = user.clone(),
            _ => (),
        }
        self.row.effort = self.effort(c);
        self.row.queued_ms += self
            .permit
            .as_ref()
            .map_or(0, |p| (p.queued + p.rpm_wait).as_millis() as i64);
        let mut l = lane(c);
        l.effort = self.row.effort.clone();
        l.tier.clone_from(&self.row.tier_sent);
        self.trace.as_mut().unwrap().attempt(l);
    }
    pub(super) fn release(&mut self) {
        self.provider = None;
        self.permit = None;
        self.current = None;
    }
    pub(super) fn note_served_tier(&mut self, tier: &str) {
        tier.clone_into(&mut self.row.tier_served);
        if let Some(last) = self.row.attempts.last_mut() {
            last.tier_served.clone_from(&self.row.tier_served);
        }
    }
    pub(super) fn end_detail(&mut self, status: u16) {
        if let Some(last) = self.row.attempts.last_mut()
            && last.status.is_none()
        {
            last.status = Some(status);
            last.elapsed_ms = self.attempt.elapsed().as_millis().min(u32::MAX as u128) as u32;
        }
    }
    // A continuation has its own trace attempt but shares the final usage row.
    pub(super) fn end_segment(&mut self, status: u16) {
        self.end_detail(status);
        self.trace.as_mut().unwrap().end_attempt(ResultInfo {
            status,
            fail: (status >= 400).then_some(trace::Failure::Cut),
            tier_served: self.row.tier_served.clone(),
            ..Default::default()
        });
    }
    pub(super) fn failed(&mut self, f: &Failure, retry: bool) {
        self.note_served_tier(&f.tier_served);
        self.end_detail(f.status);
        self.trace.as_mut().unwrap().end_attempt(ResultInfo {
            status: f.status,
            rested: f.rested,
            tier_served: self.row.tier_served.clone(),
            fail: Some(match f.reason {
                Reason::Slow => trace::Failure::Slow,
                Reason::Offline => trace::Failure::Offline,
                Reason::Proxy => trace::Failure::Transport,
                _ => trace::Failure::Http,
            }),
            ..Default::default()
        });
        if !retry {
            tokens(
                self.trace.as_mut().unwrap(),
                &mut self.row,
                f.usage.unwrap_or_default(),
            );
            return;
        }
        if let (Some(usage), Some(ticket)) = (f.usage, self.provider.take()) {
            // The tail may contain only skipped lanes. Keep this call final
            // until another send starts or a patience wait releases all caps.
            self.paid = Some(Paid {
                ticket,
                usage,
                status: f.status,
                elapsed: self.attempt.elapsed(),
            });
        }
        self.release();
    }
    pub(super) fn hand_over(&mut self) {
        if let Some(Paid {
            ticket,
            usage,
            status,
            elapsed,
        }) = self.paid.take()
        {
            self.row.handed_on = true;
            let mut row = self.row.clone();
            row.status = status.into();
            row.attempts = row.attempts.pop().into_iter().collect();
            row.tries = 1;
            tokens(self.trace.as_mut().unwrap(), &mut row, usage);
            if let Ok(call) = row.finish(elapsed) {
                // Only this copy carries the paid usage. The key still owns
                // the final outcome even if no later attempt ever begins.
                ticket.settle(call, None);
            }
        }
    }
    fn remember(&mut self, c: &Candidate, u: &Usage) {
        let s = self.g.services();
        let now = self.now();
        let stood_in = s.with(|table, served| {
            for x in &mut self.plan.order {
                x.row.rest = table
                    .active(outcome::target(x, Vendor::Other), now)
                    .cloned();
            }
            let stood = crate::affinity::stands_in(c, &self.plan.order);
            table.success(outcome::target(c, Vendor::Other), now);
            let id = outage::Served::id(
                &c.provider.id,
                &self.row.provider_account,
                &self.row.provider_key_id,
            );
            served.note(&id, now, now);
            stood
        });
        if self.plan.rules.iter().any(|r| r.decision.compact) {
            return;
        }
        let now = now.as_millisecond();
        if let Some(key) = self.plan.routing_key.take() {
            s.affinity.remember(
                key,
                c,
                crate::affinity::Completion {
                    turn: self.session.turn.number,
                    usage: u,
                    stood_in,
                    now,
                },
            );
        }
        for rule in &self.plan.rules {
            if let Some(key) = rule.key {
                s.affinity.rule_answered(key, c, u, now);
            }
        }
    }
    pub(super) fn reply_metrics(&mut self, timing: hold::Timing, usage: Usage) {
        let offset = self.attempt.duration_since(self.started);
        let since = |mark: Option<Duration>| mark.map_or(0, |m| (offset + m).as_millis() as i64);
        self.row.ttft_ms = since(timing.first);
        self.row.first_text_ms = since(timing.first_text);
        self.row.first_reasoning_ms = since(timing.reasoning_start);
        self.row.reasoning_hidden = timing.hidden_reasoning;
        self.row.flow_ms = timing.flow.map_or(0, |d| d.as_millis() as i64);
        tokens(self.trace.as_mut().unwrap(), &mut self.row, usage);
    }
    pub(super) fn completion(mut self, vendor: Vendor) -> crate::deliver::Observed {
        Box::new(
            move |hold::Outcome {
                      usage,
                      ended,
                      timing,
                      failure,
                      tier_served,
                      ..
                  },
                  served| {
                self.row.served = served;
                self.note_served_tier(&tier_served);
                self.reply_metrics(timing, usage);
                let (status, fail) = match ended {
                    Ended::Complete => {
                        if !self.plan.test_off
                            && let Some(c) = self.current.take()
                        {
                            self.remember(&c, &usage);
                        }
                        (200, None)
                    }
                    Ended::Disconnected => (499, Some(trace::Failure::Gone)),
                    _ => {
                        if !self.plan.test_off
                            && let (Some(c), Some(f)) = (&self.current, failure)
                        {
                            self.late(c, vendor, f);
                        }
                        if let (Some(d), Some(k), Some(c)) = (
                            &self.plan.affinity,
                            self.plan.routing_key.take(),
                            &self.current,
                        ) {
                            d.interrupted(
                                &self.g.services().affinity,
                                k,
                                c,
                                self.plan.rules.iter().any(|r| r.decision.compact),
                            );
                        }
                        (502, Some(trace::Failure::Cut))
                    }
                };
                self.finish(status, fail);
            },
        )
    }
    pub(super) fn counted(mut self, response: Response) -> Response {
        self.finish(response.status().as_u16(), None);
        response
    }
    pub(super) fn stop(mut self, response: Response, why: trace::Failure) -> Response {
        self.finish(response.status().as_u16(), Some(why));
        response
    }
    fn finish(&mut self, status: u16, fail: Option<trace::Failure>) {
        if let Some(key) = self.plan.routing_key.take() {
            self.g.services().affinity.opened(key);
        }
        let Some(mut trace) = self.trace.take() else {
            return;
        };
        self.end_detail(status);
        if let Some(paid) = self.paid.take() {
            self.provider = Some(paid.ticket);
            tokens(&mut trace, &mut self.row, paid.usage);
        }
        trace.finish(ResultInfo {
            ttft: self.row.ttft_ms as u64,
            queued: self.row.queued_ms as u64,
            status,
            fail,
            served: self.row.served.clone(),
            tier_served: self.row.tier_served.clone(),
            ..Default::default()
        });
        if let Some(ticket) = self.key.take() {
            // Cancelled, drained or refused between a paid handoff and the
            // next send. The previous attempt belongs only to its paid row.
            if self.row.handed_on {
                let row = &mut self.row;
                row.handed_on = false;
                row.provider.clear();
                row.provider_key_id.clear();
                row.provider_key_name.clear();
                row.provider_account.clear();
                row.served.clear();
                row.tier_sent.clear();
                row.tier_served.clear();
                row.upstream.clear();
                row.model.clone_from(&row.requested);
                row.tries = 0;
                row.attempts.clear();
                row.queued_ms = 0;
                row.up_bytes = 0;
            }
            self.row.status = status.into();
            if self.row.err_type.is_empty() {
                self.row.err_type = fail.map_or_else(String::new, |f| format!("{f:?}"));
            }
            if let Ok(call) = std::mem::take(&mut self.row).finish(self.started.elapsed()) {
                ticket.settle(call, self.provider.take());
            }
        }
        self.release();
    }
}
impl Drop for Request {
    fn drop(&mut self) {
        if self.trace.is_some() {
            self.finish(499, Some(trace::Failure::Gone));
        }
    }
}

//! Per-candidate provenance. Only accepted edits are replayed, in send order.
use super::*;
use crate::retry::{self, Fact, Replay, Sent, effort::Update};
use axum::body::Bytes;
use std::borrow::Cow;

const SERVICE_TIER: Fact = Fact::Optional("service_tier");

#[derive(Default)]
pub(in crate::run) struct Edits {
    budget: retry::Budget,
    betas: Vec<String>,
    before_updates: Option<Bytes>,
    accepted: Vec<Replay>,
    on_success: Vec<Fact>,
    first_tools: Option<Response>,
    checkpoint: bool,
}
impl Edits {
    fn sent<'a>(&'a self, call: &'a Request, c: &'a Candidate, p: &'a Prepared<'_>) -> Sent<'a> {
        let entry = call.entry(c);
        let meta = &p.encoding;
        Sent {
            body: &p.body,
            betas: &self.betas,
            levels: entry.map_or(&c.row.member.levels, |e| &e.model.efforts),
            compact: call.plan.rules.iter().any(|r| r.decision.compact),
            translated_turn: meta.translated,
            filled: meta.filled,
            before_adaptive: meta.before_adaptive.as_deref(),
            before_updates: self.before_updates.as_deref(),
            checkpoint: self.checkpoint,
            native_compaction: entry.is_some_and(|e| e.native_compaction(&c.provider)),
            chat_only: !meta.alternate,
            none_refused: meta
                .known
                .iter()
                .any(|f| matches!(f, Fact::Off) || matches!(f,Fact::Level(s) if s=="none")),
            ..Default::default()
        }
    }
    fn learned(&mut self, call: &Request, c: &Candidate, p: &mut Prepared<'_>) {
        if call.g.backend.compact() {
            p.encoding.known.retain(|fact| *fact != SERVICE_TIER);
        }
        let r = route(c, p.delivery.dest);
        self.betas = p.backend.betas(r.wire);
        let (body, betas) = retry::prepare(r, self.sent(call, c, p), &p.encoding.known);
        if let Cow::Owned(bytes) = body {
            p.replace(bytes);
        }
        self.betas = betas;
    }
    pub fn start(
        call: &Request,
        c: &Candidate,
        p: &mut Prepared<'_>,
        ask: &Ask<'_>,
        outer: &Passing,
    ) -> Self {
        let (room, plain) = outer.prior(c);
        let mut edits = Self {
            budget: retry::Budget::returning(room, plain, &outer.corrections),
            ..Default::default()
        };
        let r = route(c, p.delivery.dest);
        let now = call.now().as_millisecond();
        if r.wire == Protocol::Responses {
            edits.checkpoint = call
                .g
                .services()
                .accounts
                .as_ref()
                .is_some_and(|a| a.checkpoint(ask.body));
            if let Some(body) =
                call.g
                    .services()
                    .affinity
                    .without_refused(call.seal_key(), c, &p.body, now)
            {
                p.body = body.into();
                p.delta = None;
            }
        }
        for edit in outer.corrections.iter().filter_map(Replay::request_edit) {
            if let Some((body, _)) = edit.apply(r, edits.sent(call, c, p)) {
                p.replace(body);
                edits.accepted.push(edit);
            }
        }
        edits.learned(call, c, p);
        if let Some(n) = room {
            let edit = Replay::with_room(n);
            if let Some((body, _)) = edit.apply(r, edits.sent(call, c, p)) {
                p.replace(body);
                edits.accepted.push(edit);
            }
        }
        if plain && r.wire == Protocol::Responses {
            edits.on_success.push(Fact::NoUpdates);
        } else if r.wire == Protocol::Responses && !p.encoding.known.contains(&Fact::NoUpdates) {
            let update = Update {
                route: r,
                conversation: &call.session.id,
                vendor: p.encoding.vendor,
                enabled: ask.purpose == Purpose::Generate,
            };
            if let Some(body) = call
                .g
                .listener
                .threads
                .lock()
                .unwrap()
                .prepare(update, &p.body, now)
            {
                edits.before_updates = Some(std::mem::replace(&mut p.body, body.into()));
                p.delta = None;
            }
        }
        edits
    }
    fn advance(&mut self, p: &mut Prepared<'_>, facts: &[Fact]) {
        for f in facts {
            match f {
                Fact::Token(name) if p.encoding.filled.is_some() => p.encoding.filled = Some(name),
                Fact::Filled => p.encoding.filled = None,
                Fact::NoUpdates => self.before_updates = None,
                _ => (),
            }
        }
    }
    fn encode_again(
        &mut self,
        call: &Request,
        lane: &Lane<'_>,
        p: &mut Prepared<'_>,
    ) -> Option<()> {
        let c = lane.c;
        let opts = call.wire_options(c);
        p.body = p
            .encoding
            .encode_again(&p.delivery, &opts, lane.ask.protocol)?
            .into();
        self.replay(call, c, p)
    }
    fn replay(&mut self, call: &Request, c: &Candidate, p: &mut Prepared<'_>) -> Option<()> {
        let r = route(c, p.delivery.dest);
        p.delta = None;
        self.before_updates = None;
        // Do not call Threads::prepare on a replay, even before NoUpdates commits.
        self.learned(call, c, p);
        for edit in &self.accepted {
            let (bytes, betas) = edit.apply(r, self.sent(call, c, p))?;
            p.replace(bytes);
            self.betas = betas;
        }
        Some(())
    }
    fn change_ir(
        &mut self,
        call: &Request,
        lane: &Lane<'_>,
        p: &mut Prepared<'_>,
        err: &retry::Parsed,
    ) -> bool {
        if !p.encoding.translated
            && lane.c.provider.is_vertex()
            && p.delivery.dest == Protocol::Gemini
        {
            let Some(body) = self.budget.vertex_native(&p.body, err) else {
                return false;
            };
            p.replace(body);
            return true;
        }
        let signed = matches!(p.backend, crate::send::Backend::Account(_));
        if signed && p.encoding.translated {
            p.encoding.ir = call.retry_input(lane, p.delivery.dest);
        }
        let Some(ir) = p.encoding.ir.as_mut() else {
            return false;
        };
        self.budget.replay_vertex(ir);
        let mut next = self.budget;
        let fact = next.unforce_parsed(ir, err);
        if fact.is_none() && !(lane.c.provider.is_vertex() && next.vertex_parsed(ir, err)) {
            return false;
        }
        if !signed && self.encode_again(call, lane, p).is_none() {
            return false;
        }
        if let Some(fact) = fact {
            call.note(lane.c, p.delivery.dest, &[fact]);
        }
        self.budget = next;
        true
    }
    pub fn correct(
        &mut self,
        call: &Request,
        lane: &Lane<'_>,
        p: &mut Prepared<'_>,
        trial: (&mut Order, &mut Failure),
    ) -> bool {
        let (order, f) = trial;
        if f.body.is_empty() || f.reason != Reason::Other {
            return false;
        }
        let c = lane.c;
        let r = route(c, p.delivery.dest);
        let event = f
            .in_band
            .then(|| crate::diagnostics::stream_detail(&f.body))
            .flatten();
        let message = match event {
            Some(detail) => Cow::Owned(detail.to_string()),
            None => String::from_utf8_lossy(&f.body),
        };
        let parsed = retry::Refusal {
            status: f.status,
            message: &message,
        }
        .parse();
        let sent = self.sent(call, c, p);
        let (d, http) = if f.in_band {
            (self.budget.stream_parsed(r, sent, parsed, f.named), None)
        } else {
            (self.budget.decide_parsed(r, sent, &parsed), Some(parsed))
        };
        // A compact endpoint's refusal says nothing about generation.
        if call.g.backend.compact()
            && (d.now.contains(&SERVICE_TIER) || d.on_success.contains(&SERVICE_TIER))
        {
            return false;
        }
        call.note(c, r.wire, &d.now);
        if let Some(kind) = d.seal {
            call.g.services().affinity.refused(
                call.seal_key(),
                c,
                &p.body,
                (kind, call.now().as_millisecond()),
            );
        }
        if d.restore_tools_error {
            if let Some(first) = self.first_tools.take() {
                f.reply = Some(first);
            }
            return false;
        }
        let Some(body) = d.body else {
            if let Some(parsed) = &http
                && p.encoding.alternate
                && let Some(mark) = parsed.channel().or_else(|| {
                    outage::wrong_endpoint(f.status, parsed.message()).then_some(Fact::Endpoint)
                })
            {
                call.note(c, r.wire, &[mark]);
                f.alternate = true;
            }
            if let Some(Fact::Account { refused, takes }) =
                d.now.iter().find(|x| matches!(x, Fact::Account { .. }))
            {
                f.account_refused = true;
                if order.last() {
                    f.status = 400;
                    f.reply = Some(crate::diagnostics::effort_refusal(
                        p.delivery.provider,
                        lane.ask.protocol,
                        &message,
                        refused,
                        takes,
                    ));
                }
                return false;
            }
            return http.is_some_and(|parsed| self.change_ir(call, lane, p, &parsed));
        };
        if d.replay.trial_none() {
            self.first_tools = f.reply.take();
        }
        self.advance(p, &d.now);
        self.advance(p, &d.on_success);
        if let Some(n) = d.replay.room() {
            order.passing.room = Some((key(c), n));
        }
        if d.on_success.contains(&Fact::NoUpdates) {
            order.passing.plain = Some(key(c));
        }
        if let Some(edit) = d.replay.request_edit() {
            order.passing.corrections.push(edit);
        }
        self.accepted.push(d.replay);
        self.on_success.extend(d.on_success);
        p.replace(body);
        self.betas = d.betas;
        self.budget = d.next;
        true
    }
    pub async fn reissue(
        &mut self,
        call: &Request,
        lane: &Lane<'_>,
        p: &mut Prepared<'_>,
    ) -> Option<()> {
        if matches!(p.backend, crate::send::Backend::Account(_))
            && let Some(ir) = p.encoding.ir.take()
        {
            call.rebuild(lane, p, ir).await?;
            return self.replay(call, lane.c, p);
        }
        call.renew(lane.c, &mut p.backend, &p.body).await
    }
    pub fn betas(&self) -> &[String] {
        &self.betas
    }
    pub fn completion(
        self,
        call: Request,
        c: &Candidate,
        wire: Protocol,
        vendor: Vendor,
    ) -> crate::deliver::Observed {
        if self.on_success.is_empty() {
            return call.completion(vendor);
        }
        let c = c.clone();
        let facts = self.on_success;
        Box::new(move |outcome, served| {
            if outcome.ended == Ended::Complete {
                call.note(&c, wire, &facts);
            }
            call.completion(vendor)(outcome, served);
        })
    }
}
impl Request {
    fn seal_key(&self) -> crate::session::SessionKey {
        self.plan
            .routing_key
            .unwrap_or_else(|| self.session.key(&self.row.caller_key_id, &self.plan.scope))
    }
    pub(super) fn note(&self, c: &Candidate, wire: Protocol, facts: &[Fact]) {
        if !facts.is_empty() {
            self.g.listener.retry.lock().unwrap().remember(
                route(c, wire),
                facts,
                self.now().as_millisecond(),
            );
        }
    }
}

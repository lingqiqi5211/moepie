//! Whole Responses turns. Native checkpoints are opaque and bound to a writer.
//! Summaries use the ordinary attempt loop and its translator on each pass.
use super::*;
use crate::codex::{
    backend,
    compact::{self, Attempt, Next},
    seals::{self, Requirements, Route, Writer},
    stage::Checked,
};
use axum::http::HeaderMap;
use moepie_protocol::quirks::codex::InputMode;

#[derive(Default)]
pub(super) struct Compaction {
    pub native: Option<InputMode>,
    pub summary: Option<Box<Summary>>,
    pub whole: bool,
}
pub(super) struct Summary {
    request: compact::Ask,
    headers: HeaderMap,
}
impl Request {
    fn native(&self, rows: &[Route<'_>]) -> bool {
        let members: Vec<_> = rows
            .iter()
            .copied()
            .filter(|r| !r.candidate.fallback)
            .collect();
        if let Some((_, configured)) = self.frame.generation.groups.find(&self.budget_model)
            && configured.iter().any(|m| {
                !members.iter().any(|r| {
                    r.candidate.provider.id == m.provider && r.candidate.row.member.model == m.model
                })
            })
        {
            return false;
        }
        seals::native_for(&members, rows)
    }
    pub(super) fn compact_input(
        &self,
        ask: &Ask<'_>,
        rows: &[Route<'_>],
    ) -> Result<(Compaction, Vec<u8>), plan::NoRoute> {
        let path = &self.g.backend;
        let trigger = Requirements::inspect(ask.body, |_| None).trigger;
        let mode = if self.relaying() || path.compact() {
            InputMode::Own
        } else if trigger && !self.native(rows) {
            InputMode::Summary
        } else {
            InputMode::Native
        };
        let mut headers = ask.headers.clone();
        let mut request =
            compact::prepare(&mut headers, ask.body.to_vec(), mode, None, path.backend());
        for position in &request.input.invalid_summaries {
            eprintln!("Codex: invalid local summary at input[{position}]");
        }
        let mut state = Compaction::default();
        if request.input.compact {
            if let Some(k) = &mut request.key {
                *k = format!("{}\0{k}", self.row.caller_key_id);
            }
            if self
                .g
                .listener
                .compactions
                .lock()
                .unwrap()
                .held(&request, self.now().as_millisecond())
            {
                return Err(plan::NoRoute {
                    status: 400,
                    message: "Compaction failed repeatedly. Try again in five minutes.".into(),
                    ..Default::default()
                });
            }
            state.whole = true;
            let body = std::mem::take(&mut request.input.body);
            state.summary = Some(Box::new(Summary { request, headers }));
            return Ok((state, body));
        }
        if trigger || path.compact() {
            state.native = Some(mode);
        }
        Ok((state, request.input.body))
    }
    pub(super) async fn summary(mut self, ask: Ask<'_>, mut summary: Box<Summary>) -> Response {
        let g = self.g.clone();
        let frame = self.frame.clone();
        summary.request.input.body = self
            .account
            .body
            .take()
            .unwrap_or_else(|| ask.body.to_vec());
        let mut first = Some(self);
        let mut next = None;
        let mut kind = Attempt::Original;
        let mut selection_failure = None;
        let response = loop {
            let body: &[u8] = next
                .as_deref()
                .unwrap_or(summary.request.input.body.as_slice());
            let input = moepie_protocol::chat::Request::parse(body);
            let local = Ask {
                input: input.as_ref(),
                headers: &summary.headers,
                body,
                stream: true,
                ..ask
            };
            let mut call = first
                .take()
                .unwrap_or_else(|| Self::new(g.clone(), frame.clone(), &local));
            let response = if kind != Attempt::Original
                && let Err(reply) = call.select(&local).await
            {
                // A local checkpoint can rescue the conversation, but it does
                // not mean the upstream compactor recovered.
                selection_failure = Some(reply.status().as_u16());
                call.stop(reply, trace::Failure::NoRoute)
            } else {
                call.account.compact.whole = true;
                boxed_call(|| call.attempts(local, None, Default::default())).await
            };
            let (parts, body) = response.into_parts();
            let Ok(bytes) = axum::body::to_bytes(body, compact::SUMMARY_LIMIT).await else {
                break crate::codex::stage::failed();
            };
            let buffer = compact::Buffered {
                status: parts.status,
                headers: parts.headers,
                body: bytes.to_vec(),
            };
            let id = format!("resp_{}", g.services().clock.now().as_microsecond());
            match summary.request.summary(buffer, kind, &id) {
                Ok(Next::Retry(k, b)) => {
                    kind = k;
                    next = Some(b);
                }
                Ok(Next::Deliver(b) | Next::Refused(b)) => break backend::response(b),
                _ => break crate::codex::stage::failed(),
            }
        };
        g.listener.compactions.lock().unwrap().record(
            &summary.request,
            selection_failure.unwrap_or(response.status().as_u16()),
            g.services().clock.now().as_millisecond(),
        );
        response
    }
    pub(super) async fn accept(
        &self,
        up: Result<reqwest::Response, crate::send::SendError>,
        mut rules: hold::HoldRules,
        alive: &mut hold::KeepAlive,
        client: (&moepie_core::providers::Provider, Protocol),
    ) -> Result<Accepted, Box<Failure>> {
        if self.account.compact.whole {
            rules.whole = true;
            rules.whole_limit = compact::SUMMARY_LIMIT;
        }
        if let Some(mode) = self.account.compact.native
            && up.as_ref().is_ok_and(|r| r.status().is_success())
        {
            return Checked::read(up.unwrap(), mode)
                .await
                .map(|v| Accepted::Checked(Box::new(v)))
                .map_err(|error| Box::new(self.compact_error(error, rules.vendor, client)));
        }
        self.receive(up, rules, alive, client)
            .await
            .map(Accepted::Pass)
    }
    fn compact_error(
        &self,
        error: crate::codex::stage::Rejected,
        vendor: Vendor,
        (provider, protocol): (&moepie_core::providers::Provider, Protocol),
    ) -> Failure {
        let crate::codex::stage::Rejected::Reported(reply) = error else {
            return Failure::new(crate::codex::stage::failed());
        };
        let status = reply.status.as_u16();
        let fault = outage::fault(vendor, status, &reply.headers, &reply.body).or_else(|| {
            // An incomplete response may carry its own nested error without
            // a response.failed event. Use the same envelope as diagnostics.
            let detail = crate::diagnostics::stream_detail(&reply.body)?;
            outage::Fault::whole(vendor, status, &reply.headers, &reply.body, &detail)
        });
        self.failure(
            hold::Failure {
                status,
                effective_status: fault.as_ref().map_or(502, |f| f.status),
                named: fault.as_ref().and_then(|f| f.named),
                refusal: fault.and_then(|f| f.refusal),
                headers: reply.headers,
                tier_served: crate::trace::buffered_tier(&reply.body, vendor == Vendor::Codex),
                body: reply.body.into(),
                kind: hold::Failed::StreamError,
                usage: None,
                timing: Default::default(),
                stream_error: None,
            },
            provider,
            protocol,
        )
    }
    pub(super) fn deliver_compact(
        self,
        mut reply: Checked,
        c: &Candidate,
        (vendor, edits, dest): (Vendor, Box<passing::Edits>, Protocol),
    ) -> Response {
        let host = self.g.services().accounts.clone();
        let scope = self.row.caller_key_id.clone();
        let writer = Writer::of(c);
        let digest = reply.digest;
        let served = std::mem::take(&mut reply.served);
        let done = edits.completion(self, c, dest, vendor);
        reply.deliver(
            vendor == Vendor::Codex,
            Box::new(move |outcome| {
                if outcome.ended == Ended::Complete
                    && let Some(index) = host.as_ref().and_then(|h| h.evidence())
                {
                    index.wrote(&scope, digest, writer);
                }
                done(outcome, served);
            }),
        )
    }
}
pub(super) enum Accepted {
    Pass(hold::Passing),
    Checked(Box<Checked>),
}

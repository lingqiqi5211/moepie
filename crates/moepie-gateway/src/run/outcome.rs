use super::*;
use crate::{hold::Failed, send::SendError};
use axum::{body::Bytes, http::HeaderMap};
use moepie_core::{
    plugins::{SignIn, rpc::Advice},
    providers::Provider,
};

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/plugin_advice.rs"]
mod tests;

pub(super) struct FailureContext<'a> {
    pub order: &'a mut Order,
    pub alive: &'a hold::KeepAlive,
    pub client: Protocol,
    pub translated: bool,
}

pub(super) struct Failure {
    pub status: u16,
    pub reason: Reason,
    pub body: Bytes,
    headers: HeaderMap,
    pub reply: Option<Response>,
    pub usage: Option<Usage>,
    pub tier_served: String,
    pub delay: Option<Duration>,
    pub retryable: bool,
    pub empty: bool,
    pub in_band: bool,
    pub named: Option<u16>,
    pub alternate: bool,
    pub account_refused: bool,
    pub plugin_decided: bool,
    pub repeat: bool,
    pub rested: bool,
    pub busy: bool,
    pub ready_after: Duration,
}
impl Failure {
    pub(super) fn new(reply: Response) -> Self {
        Self {
            status: reply.status().as_u16(),
            reason: Reason::Other,
            reply: Some(reply),
            usage: None,
            tier_served: String::new(),
            delay: None,
            body: Bytes::new(),
            headers: Default::default(),
            retryable: true,
            empty: false,
            in_band: false,
            named: None,
            alternate: false,
            account_refused: false,
            plugin_decided: false,
            repeat: false,
            rested: false,
            busy: false,
            ready_after: Duration::ZERO,
        }
    }
    pub(super) fn apply_plugin_advice(&mut self, advice: Advice, status: u16) {
        let reason = match status {
            400.. if advice.sign_in == Some(SignIn::Expired) => Reason::Auth,
            400 | 422 if advice.shape_refused => Reason::Shape,
            401 => match advice.outcome(status, &self.body) {
                Some(SignIn::Expired) => Reason::Auth,
                _ if outage::plugin_model_only_401(status, &self.body) => Reason::Unserved,
                _ => Reason::Other,
            },
            _ => return,
        };
        // Skip same-lane repair. A retained sign-in can still require an
        // account verification or a model rest in the ordinary classifier.
        self.reason = reason;
        self.retryable = true;
        self.plugin_decided = true;
    }
    pub fn quota(&self) -> bool {
        matches!(self.reason, Reason::Credit | Reason::Quota)
    }
    pub fn transport(err: SendError, client: Protocol) -> Self {
        let proxy = matches!(err, SendError::Proxy);
        let mut failure = Self::new(match err {
            SendError::Full => {
                let (status, message) = crate::body::Error::Full.detail();
                crate::failure(status, message, client)
            }
            SendError::Timeout => {
                crate::failure(StatusCode::GATEWAY_TIMEOUT, "provider timed out", client)
            }
            SendError::Blocked => {
                return Self {
                    reason: Reason::Proxy,
                    ..Self::new(crate::failure(
                        StatusCode::BAD_GATEWAY,
                        "outbound route unavailable",
                        client,
                    ))
                };
            }
            SendError::Transport | SendError::Connect | SendError::Proxy => {
                crate::failure(StatusCode::BAD_GATEWAY, "cannot reach provider", client)
            }
            SendError::ClaudeFull => crate::rejection(
                StatusCode::SERVICE_UNAVAILABLE,
                crate::ErrorDetail {
                    code: Some("claude_process_limit".into()),
                    kind: crate::error_kind(StatusCode::SERVICE_UNAVAILABLE).into(),
                    message: "Claude Code processes are running, as many as may run at once".into(),
                    param: None,
                },
                client,
            ),
            SendError::ClaudeInteractiveUnavailable(why) => {
                let status = StatusCode::SERVICE_UNAVAILABLE;
                crate::rejection(
                    status,
                    crate::ErrorDetail {
                        code: Some("claude_interactive_unavailable".into()),
                        kind: crate::error_kind(status).into(),
                        message: format!("Claude Code interactive mode is unavailable: {why}"),
                        param: None,
                    },
                    client,
                )
            }
            SendError::Refusal(s, e, d) => crate::diagnostics::reject(s, *e, d, client),
        });
        if proxy {
            failure.reason = Reason::Proxy;
        }
        failure
    }
    pub fn redirect(client: Protocol) -> Self {
        Self::new(crate::failure(
            StatusCode::BAD_GATEWAY,
            "unexpected provider status",
            client,
        ))
    }
}
#[derive(Clone)]
pub(super) struct Overload;

pub(super) fn target(c: &Candidate, vendor: Vendor) -> outage::Target<'_> {
    let mut t = outage::Target {
        key: &c.row.key,
        model: &c.row.member.model,
        vendor,
        list_probe: !c.provider.is_remote()
            && !c.provider.is_vertex()
            && matches!(c.credential, Credential::Key(_)),
        ..Default::default()
    };
    match &c.credential {
        Credential::Key(_) => t.allowance_id = &c.row.key,
        Credential::Account { agent, user, .. } => {
            t.agent = agent;
            t.user = user;
            t.plugin = agent.starts_with("plugin:");
        }
        _ => (),
    }
    t
}
// Successful HTTP envelopes describe a different event from the failure
// inside them. Keep diagnostics and payload reset times, not HTTP advice.
fn strip_success_delays(f: &mut hold::Failure) {
    if f.status >= 400 {
        return;
    }
    f.headers.remove(RETRY_AFTER);
    f.headers.remove("retry-after-ms");
    f.headers.remove("x-magpie-resets-at");
    let resets: Vec<_> = f
        .headers
        .keys()
        .filter(|k| {
            let key = k.as_str();
            key.contains("ratelimit") && key.contains("reset")
        })
        .cloned()
        .collect();
    for name in resets {
        f.headers.remove(name);
    }
}
impl Request {
    pub(super) fn failure(&self, mut f: hold::Failure, p: &Provider, client: Protocol) -> Failure {
        strip_success_delays(&mut f);
        let mut reply = crate::diagnostics::held(&f, p, client);
        if f.kind == Failed::StreamError
            && f.effective_status == 502
            && hold::declared_stream(&f.headers)
        {
            reply.extensions_mut().insert(stream::InBand);
        }
        let mut problem = Failure::new(reply);
        problem.named = f.named;
        problem.in_band = f.kind == Failed::StreamError;
        problem.empty = f.kind == Failed::Empty;
        problem.status = f.effective_status;
        problem.reason = match f.kind {
            Failed::Slow => Reason::Slow,
            Failed::Refused => Reason::Refused,
            Failed::Cut | Failed::Looped | Failed::Empty | Failed::Limit => Reason::Cut,
            _ => Reason::Other,
        };
        problem.body = f.body;
        problem.headers = f.headers;
        problem.usage = f.usage;
        problem.tier_served = f.tier_served;
        problem
    }
    fn options(&self, c: &Candidate, now: Timestamp) -> outage::Options<'_> {
        let minutes = |n: i32| (n > 0).then(|| Duration::from_secs(n as u64 * 60));
        let cap = plan::setting(&c.provider, "restCap");
        let reset: String = plan::setting(&c.provider, "quotaResetAt");
        let quota_rest = (!reset.is_empty())
            .then(|| outage::next_reset(&reset, now, &moepie_core::clock::TimeZone::system()))
            .flatten()
            .map(|at| at.duration_since(now).unsigned_abs())
            .or_else(|| minutes(plan::setting(&c.provider, "quotaRest")));
        outage::Options {
            antigravity_turn: self.antigravity_turn(c),
            allowance: self.readings.allowances.get(&c.row.key),
            spend_credits: c.row.seat.credits && !c.row.seat.free,
            ordered_or_drain: matches!(c.row.routing.as_str(), "order" | "drain"),
            limit_rest_off: plan::setting(&c.provider, "limitRestOff"),
            rest_cap: minutes(cap),
            no_fail_rest: cap == -1,
            quota_rest,
            context: self.entry(c).map_or(0, |e| e.model.context.into()),
            tokens: self.row.up_bytes as u64 / 4,
            ..Default::default()
        }
    }
    fn rest(
        &self,
        table: &mut outage::RestTable,
        c: &Candidate,
        d: &mut outage::Decision,
        now: Timestamp,
    ) {
        if let Some(rest) = d.rest.take() {
            self.g
                .listener
                .scheduler
                .lock()
                .unwrap()
                .note_rest(&c.row, &rest, d.shared_pool, now);
            table.record(rest, now);
        }
    }
    fn outage_target<'a>(&self, c: &'a Candidate, vendor: Vendor) -> outage::Target<'a> {
        let mut t = target(c, vendor);
        if vendor == Vendor::OpenCode {
            let zero_cost = self.entry(c).is_some_and(|e| e.zen_free);
            t.own_free =
                moepie_protocol::quirks::zen_free::is_free_model(&c.row.member.model, zero_cost);
        }
        t
    }
    pub(super) fn late(&self, c: &Candidate, vendor: Vendor, mut f: hold::Failure) {
        if !matches!(f.kind, Failed::StreamError | Failed::Http) {
            return;
        }
        strip_success_delays(&mut f);
        let now = self.now();
        let reply = outage::Reply {
            status: f.effective_status,
            headers: &f.headers,
            body: &f.body,
            now,
        };
        let t = self.outage_target(c, vendor);
        let quota = self.g.services().with(|table, _| {
            if let Some(mut d) = outage::classify(t, reply, &self.options(c, now), table)
                && d.late_rests
            {
                self.rest(table, c, &mut d, now);
                return matches!(d.reason, Reason::Quota | Reason::Credit);
            }
            false
        });
        if quota {
            crate::own::wire::after_quota(&self.g, &self.frame, c);
        }
    }
    pub(super) fn classify_failure(
        &self,
        c: &Candidate,
        vendor: Vendor,
        mut f: Failure,
        context: FailureContext<'_>,
    ) -> Failure {
        let FailureContext {
            order,
            alive,
            client,
            translated,
        } = context;
        if f.account_refused
            || (f.plugin_decided && matches!(f.reason, Reason::Auth | Reason::Shape))
        {
            return f;
        }
        let now = self.now();
        let t = self.outage_target(c, vendor);
        let mut opts = self.options(c, now);
        opts.again = order.passing.again;
        self.g.services().with(|table, _| {
            if f.reason == Reason::Slow {
                f.rested = table.slow_start(t, now, &opts).is_some();
                return;
            }
            if matches!(
                f.reason,
                Reason::Refused | Reason::Cut | Reason::Offline | Reason::Proxy
            ) {
                return;
            }
            // Offline attribution belongs here, before classifying the original delay.
            let reply = outage::Reply {
                status: f.status,
                headers: &f.headers,
                body: &f.body,
                now,
            };
            let Some(mut d) = outage::classify(t, reply, &opts, table) else {
                return;
            };
            // The translator asked for events even for a buffered client. A
            // whole JSON error (0.1.17's "did not stream") can move to the
            // next lane, but neither a short retry nor a later round helps.
            if translated && f.in_band && f.body.trim_ascii_start().starts_with(b"{") {
                d.passing = None;
                d.busy = false;
                d.plain = None;
            }
            f.reason = d.reason;
            f.retryable = d.retryable || d.class != outage::FailureClass::Request;
            if !matches!(d.reason, Reason::Protection | Reason::Prompt) {
                f.delay = d.passing;
            }
            if d.reason == Reason::Overloaded {
                order.patience.overload(c);
            }
            if order.alike(c, &d, now, table) {
                f.reason = Reason::Prompt;
                f.delay = None;
                return;
            }
            f.busy = d.busy;
            if d.credits_again && order.credits_again(c) {
                f.repeat = true;
                f.delay = None;
                return;
            }
            if order.pass(self, c, &f, (alive, client)) {
                f.repeat = true;
                return;
            }
            f.ready_after = outage::retry_after(&f.headers, now).unwrap_or_default();
            if let Some(rest) = &d.rest
                && !matches!(
                    f.reason,
                    Reason::Prompt
                        | Reason::Protection
                        | Reason::Refused
                        | Reason::Region
                        | Reason::Overflow
                )
                && f.status != 413
            {
                if rest.reason == Reason::Overloaded {
                    f.ready_after = f
                        .ready_after
                        .max(rest.until.duration_since(now).unsigned_abs());
                    if let Some(reply) = &mut f.reply {
                        reply.extensions_mut().insert(Overload);
                    }
                }
                self.rest(table, c, &mut d, now);
                f.rested = true;
            }
        });
        self.refresh_after_rest(c, &f, now);
        if f.reason != Reason::Other
            && let Some(reply) = &mut f.reply
        {
            reply.extensions_mut().remove::<stream::InBand>();
        }
        f
    }

    fn refresh_after_rest(&self, c: &Candidate, f: &Failure, now: Timestamp) {
        if f.rested
            && matches!(f.reason, Reason::Quota | Reason::Rate | Reason::Credit)
            && let Credential::Key(k) = &c.credential
        {
            self.stale_key_allowance(&c.provider.id, &k.id, now);
        }
        if f.rested && f.quota() {
            crate::own::wire::after_quota(&self.g, &self.frame, c);
        }
    }
}

//! One visit owns its edits. A delayed return is a fresh visit. Room and
//! update decisions follow the account/model. Floors and removed seals follow
//! the whole request.
mod continuing;
mod edits;
#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/copilot_proxy.rs"]
mod tests;
use super::*;
use crate::{
    prepare::{Prepared, route},
    retry,
};
pub(super) use edits::Edits;
use moepie_core::providers::Model;

#[derive(Clone, Copy)]
pub(super) struct Lane<'a> {
    pub c: &'a Candidate,
    pub ask: &'a Ask<'a>,
}

fn copilot_refused(prepared: &Prepared<'_>, failure: &Failure) -> bool {
    let crate::send::Backend::Account(crate::codex::dispatch::Attempt::Copilot(_, turn, _)) =
        &prepared.backend
    else {
        return false;
    };
    !failure.in_band
        && (failure.status == 401 || failure.status == 400 && turn.auto_refusal(&failure.body))
}

fn request_proxy<'a>(
    backend: &'a crate::send::Backend,
    fallback: Option<&'a str>,
) -> Option<&'a str> {
    use crate::{codex::dispatch::Attempt, send::Backend};
    match backend {
        Backend::Account(Attempt::Copilot(_, turn, _)) => turn.proxy.as_deref(),
        Backend::Account(Attempt::Google { proxy, .. }) => proxy.as_deref(),
        Backend::Account(attempt) => attempt
            .checkout()
            .map_or(fallback, |account| account.proxy.as_deref()),
        _ => fallback,
    }
}

impl Lane<'_> {
    fn vendor(&self, prepared: &Prepared<'_>) -> Vendor {
        if self.c.provider.is_remote() {
            Vendor::Remote
        } else {
            prepared.encoding.vendor
        }
    }
}

pub(super) struct Ready<'a> {
    pub pass: hold::Passing,
    pub prepared: Prepared<'a>,
    pub edits: Edits,
    pub vendor: Vendor,
}
impl Ready<'_> {
    pub(super) async fn deliver(
        self,
        call: Request,
        lane: &Lane<'_>,
        model: &Model,
        order: Order,
    ) -> Response {
        let name = call.outward(model, lane.ask);
        let ask = Ask {
            model: name.unwrap_or(&model.upstream),
            ..*lane.ask
        };
        // The hold stage has committed this reply to delivery. Claude Code
        // cannot extend its interrupted reply through the upstream prefill API.
        let native = matches!(self.prepared.backend, crate::send::Backend::Claude(_));
        let mut reply = if !native && !call.plan.test_off && continuing::eligible(&self, &ask) {
            continuing::open(self, call, lane, (&ask, name.is_none()), order)
        } else {
            let delivery = self.prepared.delivery;
            let done = self
                .edits
                .completion(call, lane.c, delivery.dest, self.vendor);
            crate::deliver::finish(self.pass, delivery, &ask, name.is_none(), done).await
        };
        Request::member_headers(model, reply.headers_mut());
        reply
    }
}

pub(super) enum ResultOf<'a> {
    Ready(Box<Ready<'a>>),
    Checked(
        Box<crate::codex::stage::Checked>,
        Vendor,
        Box<Edits>,
        Protocol,
    ),
    Failed(Box<Failure>),
    Full,
    Terminal(Box<Failure>),
    Looped,
    Skip(Response),
}
fn claude_refusal<'a>(
    sent: &Result<reqwest::Response, crate::send::SendError>,
    client: Protocol,
    run: &Request,
    order: &mut Order,
) -> Option<ResultOf<'a>> {
    use crate::send::SendError;
    match sent {
        Err(SendError::ClaudeInteractiveUnavailable(why)) => Some(ResultOf::Terminal(Box::new(
            Failure::transport(SendError::ClaudeInteractiveUnavailable(why), client),
        ))),
        Err(SendError::ClaudeFull) => {
            order.claude_full(run);
            Some(ResultOf::Failed(Box::new(Failure::transport(
                SendError::ClaudeFull,
                client,
            ))))
        }
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Passing {
    pub again: u32,
    // At most one floor and two removals (reasoning, then compaction).
    corrections: Vec<retry::Replay>,
    plain: Option<(String, String)>,
    room: Option<((String, String), u64)>,
}
fn key(c: &Candidate) -> (String, String) {
    (c.row.key.clone(), c.row.member.model.clone())
}
impl Passing {
    fn prior(&self, c: &Candidate) -> (Option<u64>, bool) {
        let same = |k: &(String, String)| k.0 == c.row.key && k.1 == c.row.member.model;
        (
            self.room.as_ref().filter(|(k, _)| same(k)).map(|(_, n)| *n),
            self.plain.as_ref().is_some_and(same),
        )
    }
}

impl Order {
    // Called after counting overloads and before recording a rest. A retained
    // conversation may retry once before moving. Other busy peers take turns.
    pub(super) fn pass(
        &mut self,
        call: &Request,
        c: &Candidate,
        f: &Failure,
        guard: (&hold::KeepAlive, Protocol),
    ) -> bool {
        let (alive, client) = guard;
        if f.reason == Reason::Region && !self.first_region(c) {
            return false;
        }
        let Some(delay) = f.delay else { return false };
        if self.patience.spent(c) || alive.too_quiet(client, Instant::now() + delay) {
            return false;
        }
        if !self.kept(call, c, f) {
            if !self.last()
                || !self.patience.can_pass(f.busy)
                || matches!(
                    f.reason,
                    Reason::Overloaded
                        | Reason::Refused
                        | Reason::Protection
                        | Reason::Prompt
                        | Reason::Auth
                        | Reason::Quota
                        | Reason::Credit
                        | Reason::Zdr
                        | Reason::Overflow
                )
            {
                return false;
            }
            self.passing.again += 1;
        }
        true
    }
}

impl Request {
    pub(super) fn takes(&self, c: &Candidate) -> bool {
        if !matches!(c.credential, Credential::Account { .. }) {
            return true;
        }
        // Account effort facts have no wire component. Only the account's
        // advertised levels and its own refusals constrain this choice.
        let facts = self
            .g
            .listener
            .retry
            .lock()
            .unwrap()
            .known(route(c, Protocol::Chat), self.now().as_millisecond());
        let effort = self.effort(c);
        if effort.is_empty() {
            return true;
        }
        let listed = self
            .g
            .services()
            .accounts
            .as_ref()
            .and_then(|host| host.levels(c, self.upstream_name(c)));
        retry::learned::takes(&facts, &effort, listed.as_deref())
    }
    async fn resend(
        &mut self,
        lane: &Lane<'_>,
        order: &mut Order,
        f: Failure,
    ) -> Result<(), ResultOf<'static>> {
        self.failed(&f, true);
        self.hand_over();
        self.admit(lane.c, lane.ask, order).await.map_err(|reply| {
            self.skip(lane.c, trace::Skip::Budget);
            ResultOf::Skip(reply)
        })
    }
    async fn send_attempt(
        &mut self,
        lane: Lane<'_>,
        model: &Model,
        (prepared, betas): (&mut Prepared<'_>, &[String]),
        order: &mut Order,
    ) -> (
        Result<reqwest::Response, crate::send::SendError>,
        hold::HoldRules,
    ) {
        let Lane { c, ask } = lane;
        let dest = prepared.delivery.dest;
        self.row.effort = self.sent_effort(c, ask, prepared);
        let mut sent = tier::sent(&prepared.backend, dest, &prepared.body);
        if let Some(value) = tier::recheck(self.tier(c), &prepared.backend, &sent)
            && let Some(body) = tier::set(&prepared.body, value)
        {
            prepared.replace(body);
            sent = value.into();
        }
        let upstream = match &prepared.backend {
            crate::send::Backend::Account(crate::codex::dispatch::Attempt::Google {
                wire, ..
            }) => wire,
            _ => &model.upstream,
        };
        self.begin(c, upstream, prepared.body.len(), sent);
        let rules = self.rules(
            c,
            dest,
            lane.vendor(prepared),
            wire::HoldTarget {
                ask,
                last: order.last(),
                translated: prepared.delivery.translated(),
            },
        );
        let dispatch = self.dispatch(c, rules.first_wait);
        let send = prepared.backend.send(
            (&self.g, &dispatch),
            &model.provider,
            (prepared.body.clone(), prepared.delta.take()),
            (dest == Protocol::Messages).then_some(betas),
        );
        let up = order
            .comments
            .wait(ask.protocol, self.started, true, send)
            .await;
        (up, rules)
    }
    fn retire_region_route(
        &self,
        c: &Candidate,
        target: &reqwest::Url,
        backend: &crate::send::Backend,
    ) {
        if let Some(pool) = &self.frame.network {
            pool.retire(target, request_proxy(backend, wire::proxy(c)));
        }
    }

    async fn reject_codex(&self, backend: &crate::send::Backend, failure: &mut Failure) -> bool {
        if failure.status == 401
            && !failure.in_band
            && let crate::send::Backend::Account(attempt) = backend
            && let Some(checkout) = attempt.checkout()
            && let Some(host) = &self.g.services().accounts
            && host.codex_unauthorized(checkout, &failure.body).await
        {
            failure.reason = Reason::Auth;
            return true;
        }
        false
    }

    async fn retry_copilot<'a>(
        &mut self,
        lane: Lane<'_>,
        model: &'a Model,
        (order, failure): (&mut Order, Failure),
        pending: Option<Pending>,
    ) -> Result<Prepared<'a>, ResultOf<'a>> {
        self.resend(&lane, order, failure).await?;
        self.prepare_attempt(model, lane.ask, lane.c, pending)
            .await
            .map_err(|reply| {
                self.release();
                ResultOf::Skip(*reply)
            })
    }

    pub(super) async fn exchange<'a>(
        &mut self,
        lane: Lane<'_>,
        model: &'a Model,
        mut prepared: Prepared<'a>,
        ctx: (&mut Order, &mut hold::KeepAlive),
    ) -> ResultOf<'a> {
        let (order, alive) = ctx;
        let Lane { c, ask } = lane;
        let mut edits = Edits::start(self, c, &mut prepared, ask, &order.passing);
        let mut visited = vec![];
        let mut retried_copilot = false;
        loop {
            let dest = prepared.delivery.dest;
            let target = prepared.backend.url();
            let vendor = lane.vendor(&prepared);
            let (up, rules) = self
                .send_attempt(lane, model, (&mut prepared, edits.betas()), order)
                .await;
            if matches!(up, Err(crate::send::SendError::Full)) {
                return ResultOf::Full;
            }
            if let Some(refusal) = claude_refusal(&up, ask.protocol, self, order) {
                return refusal;
            }
            let mut f = match self
                .accept(up, rules, alive, (&model.provider, ask.protocol))
                .await
            {
                Ok(checkpoint::Accepted::Checked(reply)) => {
                    return ResultOf::Checked(reply, vendor, Box::new(edits), dest);
                }
                Ok(checkpoint::Accepted::Pass(pass)) => {
                    return ResultOf::Ready(Box::new(Ready {
                        pass,
                        prepared,
                        edits,
                        vendor,
                    }));
                }
                Err(f) if self.plan.test_off => return ResultOf::Failed(f),
                Err(f) if c.provider.is_remote() && f.status == 508 => {
                    self.failed(&f, false);
                    return ResultOf::Looped;
                }
                Err(f) => *f,
            };
            if !retried_copilot && copilot_refused(&prepared, &f) {
                retried_copilot = true;
                prepared = match self
                    .retry_copilot(lane, model, (order, f), prepared.delivery.pending.clone())
                    .await
                {
                    Ok(next) => next,
                    Err(end) => return end,
                };
                edits = Edits::start(self, c, &mut prepared, ask, &order.passing);
                continue;
            }
            if self.reject_codex(&prepared.backend, &mut f).await {
                order.reject_account(c);
                return ResultOf::Failed(Box::new(f));
            }
            if f.plugin_decided || !edits.correct(self, &lane, &mut prepared, (order, &mut f)) {
                visited.push(dest);
                if f.alternate
                    && let Ok(next) = self
                        .prepare_attempt(model, ask, c, prepared.delivery.pending.clone())
                        .await
                    && !visited.contains(&next.delivery.dest)
                {
                    prepared = next;
                    edits = Edits::start(self, c, &mut prepared, ask, &order.passing);
                } else {
                    f = self.classify_failure(
                        c,
                        vendor,
                        f,
                        outcome::FailureContext {
                            order,
                            alive,
                            client: ask.protocol,
                            translated: prepared.delivery.translated(),
                        },
                    );
                    if f.reason == Reason::Region {
                        self.retire_region_route(c, &target, &prepared.backend);
                    }
                    return ResultOf::Failed(Box::new(f));
                }
            }
            if let Err(end) = self.resend(&lane, order, f).await {
                return end;
            }
            if edits.reissue(self, &lane, &mut prepared).await.is_none() {
                self.release();
                return ResultOf::Skip(crate::failure(
                    StatusCode::BAD_GATEWAY,
                    "cannot renew account request",
                    ask.protocol,
                ));
            }
        }
    }
}

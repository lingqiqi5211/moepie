//! One request's finite queue. Deferred batches are drained at most once.
use super::*;
use moepie_core::{
    outage::Rest,
    routes::admission::{Alternative, SearchScope},
};

use std::collections::{HashMap, HashSet, VecDeque};

type Member = (String, String);
fn member(c: &Candidate) -> Member {
    (c.provider.id.clone(), c.row.member.model.clone())
}
fn effort_mate(c: &Candidate, other: &Candidate) -> bool {
    matches!(other.credential, Credential::Account { .. })
        && c.provider.id == other.provider.id
        && c.row.member.model == other.row.member.model
        && c.row.member.effort == other.row.member.effort
        && c.row.key != other.row.key
}
type Fingerprint = (Member, String);
#[derive(Default)]
pub(super) struct Order {
    queue: VecDeque<Candidate>,
    small: Vec<Candidate>,
    blocked_resort: bool,
    resort: Option<Response>,
    outgrew: bool,
    unlisted: Vec<Candidate>,
    regional: HashSet<Member>,
    unsupported: HashSet<Member>,
    signatures: HashMap<Fingerprint, (String, Option<Rest>)>,
    held: Option<(u16, String)>,
    earliest: Option<Rest>,
    // Per request, one entry per distinct attempted credential and model.
    tried: HashSet<(String, String)>,
    credits_retried: HashSet<String>,
    week_peers: Vec<Candidate>,
    week_last_quota: Option<Candidate>,
    week_resort_quota: Option<Candidate>,
    pub reset_checked: HashSet<String>,
    pub reset_spent: bool,
    cooling_round: bool,
    pub passing: passing::Passing,
    pub comments: hold::Comments,
    pub patience: patience::Patience,
    kept: bool,
    refusals: u32,
    limit: u32,
}
/// A restricted key must not learn which provider rests.
fn told(r: &Request, rest: &outage::Rest) -> outage::Rest {
    let mut rest = rest.clone();
    if r.g.identity.as_ref().is_some_and(|id| id.restricted()) {
        rest.message.clear();
    }
    rest
}
impl Order {
    pub fn new(r: &Request) -> Self {
        for c in &r.plan.order {
            wire::configure(r, c);
        }
        let now = r.now();
        // Probe selection uses the full rest expiry. A lane left out of the
        // probe may still allow an earlier request than that selected lane.
        let earliest = r.g.services().with(|table, _| {
            r.plan
                .left
                .iter()
                .filter(|l| l.reason == moepie_core::routes::Skip::Cooling)
                .filter_map(|l| {
                    table.active(
                        outage::Target {
                            key: &l.key,
                            model: &l.model,
                            ..Default::default()
                        },
                        now,
                    )
                })
                .filter(|rest| {
                    !matches!(rest.reason, Reason::Verify | Reason::Restricted)
                        && rest.asks_at(now) > now
                })
                .min_by_key(|rest| rest.asks_at(now))
                .map(|rest| told(r, rest))
        });
        Self {
            earliest,
            queue: r.plan.order.clone().into(),
            small: r.plan.small.clone(),
            unlisted: r.plan.unlisted.clone(),
            week_peers: r
                .plan
                .order
                .iter()
                .chain(&r.plan.cooling)
                .cloned()
                .collect(),
            limit: r
                .frame
                .generation
                .settings
                .refusal_retries
                .unwrap_or(u32::MAX),
            ..Default::default()
        }
    }
    pub fn resume(&mut self, next: Vec<Candidate>) {
        self.queue = next.into();
        self.earliest = None;
        self.cooling_round = true;
    }
    pub fn retry_reset(&mut self, mut lane: Candidate) {
        lane.row.reset_allowance();
        self.queue.push_front(lane);
    }
    pub fn credits_again(&mut self, c: &Candidate) -> bool {
        self.credits_retried.insert(c.row.key.clone())
    }
    pub fn can_check_week(&self, r: &Request) -> bool {
        !self.reset_spent
            && r.plan.pinned.is_none()
            && !r.readings.codex_week_resets.is_empty()
            && (self.week_last_quota.is_some() || self.week_resort_quota.is_some())
    }
    pub fn week_candidates(&mut self, r: &Request) -> Vec<Candidate> {
        if !self.can_check_week(r) {
            return Vec::new();
        }
        // A smaller route can reject the request without acquiring a rest.
        // The original roomy route remains a candidate for a week reset.
        let mut refused = self
            .week_resort_quota
            .take()
            .into_iter()
            .chain(self.week_last_quota.take());
        let Some(last) = refused.next() else {
            return Vec::new();
        };
        let small = refused.next();
        let now = r.now();
        let all_resting = r.g.services().with(|table, _| {
            self.week_peers.iter().all(|c| {
                c.row.key == last.row.key
                    || table
                        .active(outcome::target(c, Vendor::Other), now)
                        .is_some()
            })
        });
        if !all_resting {
            return Vec::new();
        }
        std::iter::once(&last)
            .chain(&small)
            .chain(&self.week_peers)
            .chain(&r.plan.week_held)
            .filter(|c| {
                !c.row.seat.free
                    && r.readings.codex_week_resets.contains(&c.row.key)
                    && self.reset_checked.insert(c.row.key.clone())
            })
            .take(4)
            .cloned()
            .collect()
    }
    // Only queued lanes can take a slow start or refusal. Unlisted accounts
    // join the queue only once a listed account reports Unserved.
    pub fn last(&self) -> bool {
        self.queue.is_empty()
    }
    fn alternative(&self, r: &Request) -> usize {
        let list: Vec<_> = self
            .queue
            .iter()
            .map(|c| Alternative {
                provider: &c.provider.id,
                who: &c.row.key,
                reserve: c.row.reserve != 0 || c.row.rest.is_some() || c.fallback,
            })
            .collect();
        r.g.admission()
            .alternative(
                &list,
                0,
                if r.plan.scope.starts_with("group/") {
                    SearchScope::Group
                } else {
                    SearchScope::Provider
                },
                false,
            )
            .unwrap_or(0)
    }
    pub fn next(&mut self, r: &mut Request) -> Option<Candidate> {
        loop {
            let index = self.alternative(r);
            let c = self.queue.remove(index)?;
            if self.patience.spent(&c) {
                r.skip(&c, trace::Skip::Cooling);
                self.expand(&c);
                continue;
            }
            let now = r.now();
            let active = r.g.services().with(|t, _| {
                let target = outcome::target(&c, Vendor::Other);
                let rest = t.active(target, now)?;
                if self.resort.is_some() {
                    return Some(None);
                }
                // A guessed reset allows one immediate probe. Ordinary backoff
                // only changes rank, so the retained probe can still be asked.
                let allowance = matches!(rest.reason, Reason::Quota | Reason::Credit)
                    && matches!(rest.status, 402 | 429)
                    && !rest.message.is_empty()
                    && (target.agent.is_empty()
                        || target.agent == "copilot" && rest.status == 402
                        || matches!(target.agent, "gemini" | "antigravity")
                            && rest.by == outage::By::Window);
                let delayed = !rest.remote
                    && rest.asks_at(now) > now
                    && (allowance || rest.vendor_timed() || rest.reason == Reason::Overloaded);
                if let Some((status, message)) = t.held(target, now) {
                    let message = if r.g.identity.as_ref().is_some_and(|id| id.restricted()) {
                        "no permitted route available"
                    } else {
                        message
                    };
                    self.held
                        .get_or_insert_with(|| (status, message.to_owned()));
                    return Some(None);
                }
                delayed.then(|| Some(told(r, rest)))
            });
            let Some(rest) = active else {
                // A plan may have changed. Defer this login just past a peer
                // that might accept the level, keeping intervening lanes in order.
                if !r.takes(&c)
                    && let Some((at, _)) = self
                        .queue
                        .iter()
                        .enumerate()
                        .skip(index)
                        .find(|(_, x)| effort_mate(&c, x) && r.takes(x))
                {
                    self.queue.insert(at + 1, c);
                    continue;
                }
                let available = |peer: &Candidate| {
                    !self.patience.spent(peer)
                        && r.g.services().with(|table, _| {
                            table
                                .active(outcome::target(peer, Vendor::Other), now)
                                .is_none()
                        })
                };
                if let Some(offset) = r.ultra_peer(&c, self.queue.iter().skip(index), available) {
                    self.queue.insert(index + offset + 1, c);
                    continue;
                }
                self.cooling_round = false;
                return Some(c);
            };
            if let Some(rest) = rest
                && self
                    .earliest
                    .as_ref()
                    .is_none_or(|old| rest.asks_at(now) < old.asks_at(now))
            {
                self.earliest = Some(rest);
            }
            r.skip(&c, trace::Skip::Cooling);
            self.expand(&c);
        }
    }
    // A skipped last login also exhausts the listed accounts of this member.
    pub fn expand(&mut self, c: &Candidate) {
        if self.unlisted.is_empty() || self.unsupported.is_empty() {
            return;
        }
        let mate = |x: &Candidate| {
            x.provider.id == c.provider.id && x.row.member.model == c.row.member.model
        };
        if self.queue.iter().any(mate) || !self.unsupported.remove(&member(c)) {
            return;
        }
        let (batch, other) = std::mem::take(&mut self.unlisted)
            .into_iter()
            .partition::<Vec<_>, _>(mate);
        self.unlisted = other;
        if self.resort.is_none() {
            self.week_peers.extend(batch.iter().cloned());
        }
        for candidate in batch.into_iter().rev() {
            self.queue.push_front(candidate);
        }
    }
    pub fn alike(
        &mut self,
        c: &Candidate,
        d: &outage::Decision,
        now: Timestamp,
        table: &mut outage::RestTable,
    ) -> bool {
        let Some(plain) = &d.plain else { return false };
        if d.status != 403 && !table.answered_lately(&c.row.key, now) {
            return false;
        }
        let item = self
            .signatures
            .entry((member(c), plain.clone()))
            .or_insert_with(|| (c.row.key.clone(), d.rest.clone()));
        if item.0 == c.row.key {
            return false;
        }
        if let Some(previous) = item.1.take() {
            table.undo(&previous);
        }
        true
    }
    pub fn first_region(&mut self, c: &Candidate) -> bool {
        if self.regional.insert(member(c)) {
            return true;
        }
        let mate = |x: &Candidate| {
            x.provider.id == c.provider.id && x.row.member.model == c.row.member.model
        };
        self.drop_where(mate);
        self.patience.exclude(mate);
        false
    }
    pub fn kept(&mut self, r: &Request, c: &Candidate, f: &Failure) -> bool {
        let kept = r
            .plan
            .affinity
            .as_ref()
            .is_some_and(|a| a.kept.is_some() && a.why != "strict")
            && r.plan
                .order
                .first()
                .is_some_and(|first| first.row.key == c.row.key);
        if self.kept
            || self.patience.spent(c)
            || !kept
            || self.last()
            || !f.busy
            || f.status == 429
            || !matches!(f.reason, Reason::Other | Reason::Overloaded)
        {
            return false;
        }
        self.kept = true;
        true
    }
    pub fn congested(&mut self, provider: &str) {
        // MaxAccounts bounds concurrency across logins. Only an upstream
        // failure can open a reserve, never a full local queue.
        self.drop_where(|c| c.provider.id == provider && c.row.reserve > 0);
    }
    pub(super) fn reject_account(&mut self, c: &Candidate) {
        self.drop_where(|x| x.row.key == c.row.key);
    }
    pub fn claude_full(&mut self, r: &Request) {
        // The local process budget is shared by all seats in this request.
        let local = |c: &Candidate| r.claude_host(c).is_some();
        self.drop_where(local);
        self.patience.exclude(local);
    }
    fn drop_where(&mut self, exclude: impl Fn(&Candidate) -> bool) {
        self.queue.retain(|x| !exclude(x));
        self.small.retain(|x| !exclude(x));
        self.unlisted.retain(|x| !exclude(x));
    }
    pub fn failed(&mut self, r: &Request, c: &Candidate, f: &Failure) -> bool {
        self.week_last_quota = (f.reason == Reason::Quota && !f.repeat).then(|| c.clone());
        self.tried
            .insert((c.row.key.clone(), c.row.member.model.clone()));
        self.outgrew = f.reason == Reason::Overflow || f.status == 413;
        let down = f.status >= 500 && matches!(f.reason, Reason::Other | Reason::Overloaded);
        if !f.quota() && !down {
            self.blocked_resort = true;
        }
        let key = member(c);
        let mate = |x: &Candidate| {
            x.provider.id == c.provider.id && x.row.member.model == c.row.member.model
        };
        if f.reason == Reason::Unserved {
            self.unsupported.insert(key.clone());
        }
        if !matches!(
            f.reason,
            Reason::Prompt | Reason::Refused | Reason::Overflow
        ) && f.status != 413
        {
            self.expand(c);
        }
        if f.account_refused {
            let now = r.now();
            r.g.services().with(|table, _| {
                self.queue.make_contiguous().sort_by_cached_key(|x| {
                    !effort_mate(c, x)
                        || table
                            .active(outcome::target(x, Vendor::Other), now)
                            .is_some()
                });
            });
            return !self.last();
        }
        match f.reason {
            Reason::Refused => {
                if self.refusals >= self.limit {
                    return false;
                }
                self.refusals += 1;
                self.queue.make_contiguous().sort_by_key(|x| !mate(x));
            }
            Reason::Prompt => self.queue.make_contiguous().sort_by_key(mate),
            Reason::Cut if f.empty => self.queue.make_contiguous().sort_by_key(mate),
            Reason::Zdr => self.drop_where(mate),
            Reason::Shape => (),
            Reason::Protection => self.drop_where(|x| x.provider.id == c.provider.id),
            Reason::Region if !f.repeat => (),
            Reason::Overflow => {
                let bytes = f.status == 413;
                self.drop_where(|x| {
                    mate(x)
                        || !bytes
                            && r.entry(x).is_some_and(|e| {
                                e.model.context > 0
                                    && r.row.up_bytes / 4 >= i64::from(e.model.context)
                            })
                });
            }
            _ if f.repeat => self.queue.push_front(c.clone()),
            _ if f.status == 413 => self.drop_where(mate),
            _ if !f.retryable => return false,
            _ => (),
        }
        !self.last()
    }
    pub fn resort(&mut self, r: &Request, last: &mut Option<Response>) -> bool {
        if self.blocked_resort || last.is_none() || r.plan.pinned.is_some() || self.small.is_empty()
        {
            return false;
        }
        // Order::next checks the live rest table for each fallback, including
        // ordinary account cooldowns acquired since the plan was made.
        self.queue.extend(self.small.drain(..));
        self.week_resort_quota.clone_from(&self.week_last_quota);
        self.resort = last.take();
        true
    }
    // Like soonestBack, a single ready lane means there is no shared delay.
    fn soonest(&self, run: &Request, now: Timestamp) -> Option<Timestamp> {
        run.g.services().with(|table, _| {
            let mut first = self.earliest.as_ref().map(|rest| rest.asks_at(now));
            for (key, model) in &self.tried {
                let target = outage::Target {
                    key,
                    model,
                    ..Default::default()
                };
                let at = table.active(target, now)?.asks_at(now);
                first = Some(first.map_or(at, |old: Timestamp| old.min(at)));
            }
            first.filter(|at| *at > now)
        })
    }
    pub fn result(mut self, last: Option<Response>, protocol: Protocol, run: &Request) -> Response {
        let now = run.now();
        // Only a fresh round with no available lane supersedes the earlier reply.
        if self.resort.is_none() && self.cooling_round && self.earliest.is_some() {
            return self.exhausted(protocol, now);
        }
        // Told that a fallback is too small, the client can compact its history.
        // Any other failure there keeps the cause of asking it.
        let Some(mut reply) = self
            .resort
            .take_if(|_| !self.outgrew || last.is_none())
            .or(last)
        else {
            return self.exhausted(protocol, now);
        };
        if (reply.status() == StatusCode::TOO_MANY_REQUESTS
            || reply.extensions().get::<outcome::Overload>().is_some())
            && !reply.headers().contains_key(RETRY_AFTER)
            && !reply.headers().contains_key("retry-after-ms")
            && let Some(at) = self.soonest(run, now)
        {
            retry_at(&mut reply, at, now);
        }
        reply
    }
    pub fn exhausted(&self, protocol: Protocol, now: Timestamp) -> Response {
        let Some(rest) = &self.earliest else {
            if let Some((status, message)) = &self.held {
                return crate::failure(
                    StatusCode::from_u16(*status).unwrap_or(StatusCode::FORBIDDEN),
                    message,
                    protocol,
                );
            }
            return crate::failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "no route available",
                protocol,
            );
        };
        let status = StatusCode::from_u16(rest.status)
            .ok()
            .filter(|s| s.is_client_error() || s.is_server_error())
            .unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
        let message = if rest.status == 429
            && rest
                .message
                .to_ascii_lowercase()
                .contains("opencode free tier")
        {
            // Not its own words, which may hold more than the reason.
            crate::zen_free::LIMIT
        } else {
            "all routes temporarily unavailable"
        };
        let mut reply = crate::failure(status, message, protocol);
        retry_at(&mut reply, rest.asks_at(now), now);
        reply
    }
}
fn retry_at(reply: &mut Response, at: Timestamp, now: Timestamp) {
    let delay = (at.duration_since(now).as_secs_f64().ceil() as u64).max(1);
    reply.headers_mut().insert(RETRY_AFTER, delay.into());
}

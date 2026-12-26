//! A round revisits only the busy members of this request's pinned plan.
use super::*;
use std::collections::HashMap;
use tokio::time::sleep_until;

struct Busy {
    lane: Candidate,
    ready: Instant,
    overloaded: bool,
    effort: String,
}
#[derive(Default)]
pub(super) struct Patience {
    busy: Vec<Busy>,
    overloads: HashMap<(String, String), u8>,
    exhausted: Option<Instant>,
    rounds: u32,
}
pub(super) struct Round {
    at: Instant,
    lanes: Vec<Candidate>,
}
impl Patience {
    // Count responses before either the affinity retry or a new round is chosen.
    pub fn overload(&mut self, c: &Candidate) {
        let asks = self
            .overloads
            .entry((c.row.key.clone(), c.row.member.model.clone()))
            .or_default();
        *asks = asks.saturating_add(1);
        if *asks >= 2 {
            self.busy.retain(|b| {
                b.lane.row.key != c.row.key || b.lane.row.member.model != c.row.member.model
            });
        }
    }
    pub fn exclude(&mut self, skip: impl Fn(&Candidate) -> bool) {
        self.busy.retain(|b| !skip(&b.lane));
    }
    pub fn solo(&self) -> bool {
        self.busy.is_empty() && self.exhausted.is_none()
    }
    pub fn spent(&self, c: &Candidate) -> bool {
        !self.overloads.is_empty()
            && self
                .overloads
                .get(&(c.row.key.clone(), c.row.member.model.clone()))
                .is_some_and(|n| *n >= 2)
    }
    pub fn note(&mut self, run: &Request, c: &Candidate, f: &Failure, last: bool) {
        // A short same-lane retry before any member joins a round belongs
        // to the passing policy. Overloaded models must honor their own rest.
        let overloaded = f.reason == Reason::Overloaded;
        if last
            && !f.busy
            && !(run.plan.scope.starts_with("group/")
                && matches!(f.reason, Reason::Quota | Reason::Credit))
        {
            self.busy.clear();
        }
        if !f.busy
            || f.repeat
            || self.spent(c)
            || c.policy.patience == 0
            || last && self.busy.is_empty() && !overloaded && f.delay.is_some() && self.rounds == 0
        {
            return;
        }
        let key = (&c.row.key, &c.row.member.model);
        let effort = run.effort(c);
        let same = |b: &Busy| (&b.lane.row.key, &b.lane.row.member.model) == key;
        if !self.busy.iter().any(|b| same(b) && b.effort == effort)
            && let Some(ready) = Instant::now().checked_add(f.ready_after)
        {
            self.busy.push(Busy {
                lane: c.clone(),
                ready,
                overloaded,
                effort,
            });
        }
    }
    pub fn next(&mut self, alive: &hold::KeepAlive, client: Protocol) -> Option<Round> {
        if self.busy.is_empty() || self.rounds >= 12 {
            return None;
        }
        let now = Instant::now();
        let start = *self.exhausted.get_or_insert(now);
        let backoff = Duration::from_secs((2u64 << self.rounds).min(30));
        let end = |b: &Busy| start + Duration::from_secs(b.lane.policy.patience.min(240).into());
        // Retry-After is rounded to seconds. Allow the final partial second.
        for b in &mut self.busy {
            let deadline = end(b);
            if b.ready > deadline && b.ready <= deadline + Duration::from_secs(1) {
                b.ready = deadline;
            }
        }
        let at = self.busy.iter().map(|b| b.ready).min()?.max(now + backoff);
        self.busy.retain(|b| at <= end(b));
        if self.busy.is_empty() || alive.too_quiet(client, at) {
            return None;
        }
        // Only overloads must sit out the whole round. A delayed ordinary
        // failure can still be tried once the ready lanes have failed.
        let (ready, later): (Vec<_>, _) = self.busy.drain(..).partition(|b| b.ready <= at);
        let mut lanes: Vec<_> = ready.into_iter().map(|b| b.lane).collect();
        let have_ready = !lanes.is_empty();
        for b in later {
            if have_ready && b.overloaded {
                self.busy.push(b);
            } else {
                lanes.push(b.lane);
            }
        }
        self.rounds += 1;
        Some(Round { at, lanes })
    }
}
impl Round {
    pub fn backoff(delay: Duration) -> Self {
        Self {
            at: Instant::now() + delay,
            lanes: vec![],
        }
    }
    pub async fn wait(
        self,
        run: &mut Request,
        ask: &Ask<'_>,
        alive: &mut hold::KeepAlive,
    ) -> Result<Vec<Candidate>, Response> {
        // Drop the key hold as well. A disconnect here still gets its own
        // final 499 record, separate from any paid handoff.
        run.hand_over();
        run.release();
        if matches!(run.key, Some(billing::Lease::Reserved(_))) {
            run.key = run
                .g
                .services()
                .billing
                .as_ref()
                .and_then(billing::Billing::unreserved);
        }
        let comments = ask.stream && ask.protocol != Protocol::Gemini;
        let mut next = alive.next_comment(run.started);
        loop {
            let tick = self.at.min(Instant::now() + Duration::from_secs(30));
            tokio::select! {
                biased;
                _ = run.g.sockets.draining() => return Err(crate::failure(StatusCode::SERVICE_UNAVAILABLE,"gateway shutting down", ask.protocol)),
                _ = sleep_until(tick) => if tick == self.at {break},
                _ = sleep_until(next), if comments => {
                    alive.comment(ask.protocol);
                    next = alive.next_comment(run.started).max(Instant::now() + Duration::from_millis(100));
                },
            }
        }
        run.reserve_key(ask).await.map_err(|e| {
            crate::diagnostics::reject(
                StatusCode::from_u16(e.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                crate::ErrorDetail {
                    message: e.message,
                    kind: "gateway_error".into(),
                    param: None,
                    code: None,
                },
                e.retry_after.map(Into::into),
                ask.protocol,
            )
        })?;
        Ok(self.lanes)
    }
}

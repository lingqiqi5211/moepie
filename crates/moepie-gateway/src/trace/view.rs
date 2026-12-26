use super::*;
use std::time::Duration;
#[derive(Clone, Debug, Serialize)]
pub struct Active {
    pub id: u64,
    pub started: String,
    pub agent: String,
    pub model: String,
    pub provider: String,
    pub phase: String,
    pub ms: u64,
    pub route: Option<u64>,
}
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Busy {
    pub requests: usize,
    pub codex: usize,
    pub last_ms: Option<i64>,
    pub codex_last_ms: Option<i64>,
}
#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub seq: u64,
    pub routes: Vec<Route>,
    pub ids: Vec<u64>,
    pub totals: Totals,
}
#[derive(Debug, Serialize)]
pub struct Latest {
    pub seq: u64,
    pub route: Option<SessionRoute>,
}
#[derive(Debug, Serialize)]
pub struct SessionRoute {
    pub id: u64,
    pub time: String,
    pub asked: String,
    pub asked_effort: String,
    pub asked_tier: String,
    pub kind: String,
    pub group: String,
    pub rule: usize,
    pub model: String,
    pub effort: String,
    pub tier: String,
    pub tier_served: String,
    pub served: String,
    pub tries: Vec<RouteTry>,
    pub done: bool,
    pub status: u16,
    pub error: Option<Failure>,
    pub ms: u64,
    pub ttft_ms: u64,
}
#[derive(Debug, Serialize)]
pub struct RouteTry {
    pub model: String,
    pub effort: String,
    pub tier: String,
    pub tier_served: String,
    pub done: bool,
    pub status: u16,
    pub fail: Option<Failure>,
    pub ms: u64,
}
impl Reader<'_> {
    fn restricted(self) -> bool {
        self.who.is_some_and(|w| w.restricted() || w.limited())
    }
    fn authorize(self) -> Result<(), Denied> {
        if self.who.is_some_and(|who| who.browser) {
            return Err(Denied::Forbidden);
        }
        match self.origin {
            Origin::Local => Ok(()),
            Origin::Shared if self.who.is_some() => Ok(()),
            _ => Err(Denied::Forbidden),
        }
    }
    fn owner(self) -> Result<(), Denied> {
        self.authorize()?;
        if self.origin != Origin::Local {
            return Err(Denied::Forbidden);
        }
        if self.restricted() {
            return Err(Denied::Restricted);
        }
        Ok(())
    }
}
impl From<&Route> for SessionRoute {
    fn from(r: &Route) -> Self {
        let tries: Vec<_> = r
            .tries
            .iter()
            .map(|a| {
                let l = &a.lane;
                let model = if l.provider.is_empty() || l.model.is_empty() {
                    l.model.clone()
                } else {
                    format!("{}/{}", l.provider, l.model)
                };
                RouteTry {
                    model,
                    effort: l.effort.clone(),
                    tier: l.tier.clone(),
                    tier_served: a.result.tier_served.clone(),
                    done: a.done,
                    status: a.result.status,
                    fail: a.result.fail,
                    ms: a.ms,
                }
            })
            .collect();
        let last = tries.last();
        let delivery = r.tries.last().map_or(&r.result, |a| &a.result);
        Self {
            id: r.id,
            time: r.time.clone(),
            asked: r.model.clone(),
            asked_effort: r.effort.clone(),
            asked_tier: r.tier.clone(),
            kind: r.kind.clone(),
            group: r.group.clone(),
            rule: r.rule,
            model: last.map(|t| t.model.clone()).unwrap_or_default(),
            effort: last.map(|t| t.effort.clone()).unwrap_or_default(),
            tier: last.map(|t| t.tier.clone()).unwrap_or_default(),
            tier_served: delivery.tier_served.clone(),
            served: delivery.served.clone(),
            tries,
            done: r.done,
            status: r.result.status,
            error: r.result.fail,
            ms: r.ms,
            ttft_ms: delivery.ttft,
        }
    }
}
impl Trace {
    pub fn active(&self, reader: Reader<'_>) -> Result<Vec<Active>, Denied> {
        reader.owner()?;
        self.concurrent(reader)
    }
    /// The concurrency endpoint also allows an unrestricted shared key.
    pub(crate) fn concurrent(&self, reader: Reader<'_>) -> Result<Vec<Active>, Denied> {
        reader.authorize()?;
        if reader.restricted() {
            return Err(Denied::Restricted);
        }
        let now = self.clock.now().as_millisecond();
        Ok(self
            .lock()
            .live
            .values()
            .map(|v| Active {
                ms: store::elapsed(v.since, now),
                ..v.active.clone()
            })
            .collect())
    }
    pub fn snapshot(&self, reader: Reader<'_>, after: u64) -> Result<Snapshot, Denied> {
        reader.owner()?;
        let state = self.lock();
        let after = if after > state.seq { 0 } else { after };
        Ok(Snapshot {
            seq: state.seq,
            totals: state.totals,
            ids: state.records.iter().map(|r| r.route.id).collect(),
            routes: state
                .records
                .iter()
                .filter(|r| r.route.seq > after)
                .map(|r| r.route.clone())
                .collect(),
        })
    }
    pub async fn poll(
        &self,
        reader: Reader<'_>,
        after: u64,
        wait: Duration,
    ) -> Result<Snapshot, Denied> {
        use tokio::time::{Instant, sleep_until, timeout_at};
        let deadline = Instant::now() + wait.min(Duration::from_secs(25));
        loop {
            // A broadcast after the snapshot is observed even before the first poll.
            let changed = self.changed.notified();
            let snapshot = self.snapshot(reader, after)?;
            if !snapshot.routes.is_empty() || Instant::now() >= deadline {
                return Ok(snapshot);
            }
            if timeout_at(deadline, changed).await.is_ok() {
                let gather = Instant::now() + Duration::from_millis(250);
                sleep_until(gather.min(deadline)).await;
            }
            // A placeholder can disappear while gathering the burst.
        }
    }
    /// Shared means LAN sharing was authorized by the outer guard. As in
    /// /route, a limited key can ask about its own calls only. No account IDs.
    pub async fn latest(
        &self,
        reader: Reader<'_>,
        session: &str,
        after: u64,
        wait: Duration,
    ) -> Result<Latest, Denied> {
        reader.authorize()?;
        let session = store::session_id(session).ok_or(Denied::MissingSession)?;
        let only = reader
            .who
            .filter(|_| reader.restricted())
            .map(|w| <[u8; 32]>::from(Sha256::digest(&w.key_id)));
        let deadline = tokio::time::Instant::now() + wait.min(Duration::from_secs(60));
        loop {
            let changed = self.changed.notified();
            {
                let state = self.lock();
                let found =
                    state.records.iter().rev().find(|r| {
                        r.session == Some(session) && only.is_none_or(|key| key == r.caller)
                    });
                let seq = found.map_or(0, |v| v.route.seq);
                if seq > after || state.seq < after || tokio::time::Instant::now() >= deadline {
                    return Ok(Latest {
                        seq,
                        route: found.map(|r| SessionRoute::from(&r.route)),
                    });
                }
            }
            let _ = tokio::time::timeout_at(deadline, changed).await;
        }
    }
}

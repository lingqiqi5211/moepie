use super::*;
use moepie_core::clock::Clock;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::sync::Notify;

// The history owns only bounded records, never request guards. Live counters
// are keyed by admission ID and released on Drop even if a record was evicted.
#[derive(Clone)]
pub struct Trace {
    pub(super) clock: Arc<dyn Clock>,
    state: Arc<Mutex<State>>,
    pub(super) changed: Arc<Notify>,
}
pub(super) struct State {
    next: u64,
    keep: usize,
    hard: usize,
    limit: usize,
    used: usize,
    busy: Busy,
    pub seq: u64,
    pub totals: Totals,
    pub live: BTreeMap<u64, Live>,
    pub records: VecDeque<Record>,
}
pub(super) struct Live {
    pub active: Active,
    pub since: i64,
    lane: Option<(String, String)>,
}
pub(super) struct Record {
    pub route: Route,
    pub session: Option<[u8; 32]>,
    pub caller: [u8; 32],
    bytes: usize,
    // Recount large plans only on replacement. Attempts except the last are immutable.
    lanes: usize,
    previous_tries: usize,
}
#[must_use = "keep the request until delivery or cancellation"]
pub struct Request {
    trace: Trace,
    id: u64,
    start: i64,
    pending: Option<Record>,
    routed: bool,
    attempting: Option<i64>,
    rested: bool,
    rerouted: u64,
    // Replaced if a continuation reports a more recent snapshot.
    final_usage: Vec<RouteUsage>,
    closed: bool,
}

pub(super) fn session_id(raw: &str) -> Option<[u8; 32]> {
    let id = raw.trim();
    (!id.is_empty())
        .then(|| Sha256::digest(&id.as_bytes()[..id.floor_char_boundary(id.len().min(128))]).into())
}
pub(super) fn elapsed(start: i64, now: i64) -> u64 {
    now.saturating_sub(start).max(0) as u64
}
fn label(s: &str) -> String {
    s[..s.floor_char_boundary(s.len().min(512))].into()
}
impl Trace {
    /// The legacy 60-row history may temporarily keep 120 live rows.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self::limits(clock, 60, 120, 8 << 20)
    }
    pub fn bounded(clock: Arc<dyn Clock>, keep: usize, bytes: usize) -> Self {
        Self::limits(clock, keep, keep, bytes)
    }
    fn limits(clock: Arc<dyn Clock>, keep: usize, hard: usize, limit: usize) -> Self {
        let state = State {
            keep,
            hard,
            limit,
            used: 0,
            next: 0,
            seq: 0,
            live: BTreeMap::new(),
            records: VecDeque::new(),
            busy: Busy::default(),
            totals: Totals::default(),
        };
        Self {
            clock,
            state: Arc::new(Mutex::new(state)),
            changed: Arc::default(),
        }
    }
    pub(super) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub fn begin(&self, start: Start<'_>) -> Request {
        let now = self.clock.now();
        let since = now.as_millisecond();
        let mut route = Route {
            time: now.to_string(),
            agent: label(start.agent),
            model: label(start.model),
            kind: label(start.kind),
            effort: label(start.effort),
            tier: label(start.tier),
            folder: label(&short_folder(start.folder)),
            ..Route::default()
        };
        let session = session_id(start.session);
        let caller = Sha256::digest(start.key_id).into();
        let mut state = self.lock();
        state.next = state.next.max(since.max(0) as u64) + 1;
        let id = state.next;
        route.id = id;
        let active = Active {
            id,
            started: route.time.clone(),
            agent: route.agent.clone(),
            model: route.model.clone(),
            provider: String::new(),
            phase: String::new(),
            ms: 0,
            route: None,
        };
        state.live.insert(
            id,
            Live {
                active,
                since,
                lane: None,
            },
        );
        state.busy.requests += 1;
        state.busy.codex += usize::from(start.agent == "codex");
        Request {
            trace: self.clone(),
            id,
            start: since,
            pending: Some(Record {
                route,
                session,
                caller,
                bytes: 0,
                lanes: 0,
                previous_tries: 0,
            }),
            routed: false,
            attempting: None,
            rested: false,
            rerouted: 0,
            final_usage: Vec::new(),
            closed: false,
        }
    }
    pub fn busy(&self) -> Busy {
        self.lock().busy
    }
    pub fn lane_busy(&self, lane: &Lane) -> usize {
        self.lock()
            .live
            .values()
            .filter(|v| {
                v.lane
                    .as_ref()
                    .is_some_and(|(id, m)| id == lane.id() && m == &lane.model)
            })
            .count()
    }
}

// Charge owned capacity including spare slots, nested strings and vector storage.
fn lane_bytes(l: &Lane) -> usize {
    l.id.capacity()
        + l.model.capacity()
        + l.provider.capacity()
        + l.effort.capacity()
        + l.tier.capacity()
        + l.soon.capacity() * size_of::<Option<String>>()
        + l.soon.iter().flatten().map(String::capacity).sum::<usize>()
        + l.lapse.as_ref().map_or(0, String::capacity)
        + l.count.as_ref().map_or(0, |c| c.unit.capacity())
}
fn result_bytes(r: &ResultInfo) -> usize {
    r.served.capacity() + r.tier_served.capacity()
}
fn attempt_bytes(a: &Attempt) -> usize {
    lane_bytes(&a.lane) + a.start.capacity() + result_bytes(&a.result)
}
fn footprint(rec: &Record) -> usize {
    let r = &rec.route;
    size_of::<Record>()
        + [
            &r.time,
            &r.agent,
            &r.kind,
            &r.folder,
            &r.model,
            &r.effort,
            &r.tier,
            &r.group,
            &r.provider,
            &r.phase,
        ]
        .into_iter()
        .map(String::capacity)
        .sum::<usize>()
        + result_bytes(&r.result)
        + r.usage.capacity() * size_of::<RouteUsage>()
        + r.usage
            .iter()
            .map(|u| u.provider.capacity() + u.model.capacity())
            .sum::<usize>()
        + (r.order.capacity() + r.left.capacity()) * size_of::<Lane>()
        + rec.lanes
        + r.tries.capacity() * size_of::<Attempt>()
        + rec.previous_tries
        + r.tries.last().map_or(0, attempt_bytes)
}
impl State {
    fn remove(&mut self, index: usize) {
        self.used -= self.records.remove(index).unwrap().bytes;
    }
    fn trim(&mut self) {
        while self.records.len() > self.keep || self.used > self.limit {
            if let Some(done) = self.records.iter().position(|r| r.route.done) {
                self.remove(done);
            } else if self.records.len() > self.hard || self.used > self.limit {
                self.remove(0);
            } else {
                break;
            }
        }
    }
    fn change(&mut self, id: u64, edit: impl FnOnce(&mut Record)) -> bool {
        let Some(rec) = self.records.iter_mut().find(|r| r.route.id == id) else {
            return false;
        };
        self.used -= rec.bytes;
        edit(rec);
        self.seq += 1;
        rec.route.seq = self.seq;
        rec.bytes = footprint(rec);
        self.used += rec.bytes;
        self.trim();
        true
    }
}
impl Request {
    fn notify(&self, state: MutexGuard<'_, State>, changed: bool) {
        drop(state);
        if changed {
            self.trace.changed.notify_waiters();
        }
    }
    pub fn id(&self) -> u64 {
        self.id
    }
    fn update(&self, edit: impl FnOnce(&mut Live), record: impl FnOnce(&mut Record)) {
        let mut state = self.trace.lock();
        if let Some(live) = state.live.get_mut(&self.id) {
            edit(live);
        }
        let changed = state.change(self.id, record);
        self.notify(state, changed);
    }
    pub fn phase(&mut self, phase: &'static str) {
        if let Some(rec) = &mut self.pending {
            rec.route.phase = phase.into();
            if let Some(v) = self.trace.lock().live.get_mut(&self.id) {
                v.active.phase = phase.into();
            }
            return;
        }
        self.update(
            |v| v.active.phase = phase.into(),
            |r| r.route.phase = phase.into(),
        );
    }
    fn publish(&mut self, model: &str, plan: Option<Plan>) {
        let lanes = plan
            .as_ref()
            .map_or(0, |p| p.order.iter().chain(&p.left).map(lane_bytes).sum());
        let mut state = self.trace.lock();
        if let Some(mut rec) = self.pending.take() {
            if rec.route.folder.is_empty()
                && rec.session.is_some()
                && let Some(old) = state.records.iter().rev().find(|r| {
                    r.session == rec.session
                        && r.caller == rec.caller
                        && r.route.agent == rec.route.agent
                        && !r.route.folder.is_empty()
                })
            {
                rec.route.folder.clone_from(&old.route.folder);
            }
            state.records.push_back(rec);
        }
        if let Some(v) = state.live.get_mut(&self.id) {
            v.active.route = Some(self.id);
            if !model.is_empty() {
                v.active.model = label(model);
            }
        }
        let changed = state.change(self.id, |rec| {
            let r = &mut rec.route;
            if !model.is_empty() {
                r.model = label(model);
            }
            if let Some(p) = plan {
                rec.lanes = lanes + r.left.iter().map(lane_bytes).sum::<usize>();
                r.group = p.group;
                r.rule = p.rule;
                r.order = p.order;
                if r.left.is_empty() {
                    r.left = p.left;
                } else {
                    r.left.extend(p.left);
                }
            }
        });
        self.notify(state, changed);
    }
    /// Only a placeholder until routed. A quick non-generation request leaves none.
    pub fn show(&mut self, model: &str) {
        if self.pending.is_some() {
            self.publish(model, None);
        }
    }
    pub fn routed(&mut self, plan: Plan) {
        self.routed = true;
        self.publish("", Some(plan));
    }
    pub fn skip(&mut self, mut lane: Lane, reason: Skip) {
        lane.skip = Some(reason);
        let append = |r: &mut Record| {
            r.lanes += lane_bytes(&lane);
            r.route.left.push(lane);
        };
        if let Some(rec) = &mut self.pending {
            append(rec);
        } else {
            self.update(|_| {}, append);
        }
    }
    pub fn attempt(&mut self, lane: Lane) {
        if !self.routed {
            self.routed(Plan::default());
        }
        if self.attempting.is_some() {
            self.end_attempt(ResultInfo {
                fail: Some(Failure::Cut),
                ..Default::default()
            });
        }
        self.rerouted += u64::from(self.rested);
        self.rested = false;
        let now = self.trace.clock.now();
        self.attempting = Some(now.as_millisecond());
        let start = now.to_string();
        let provider = label(&lane.provider);
        let key = (lane.id.clone(), lane.model.clone());
        self.update(
            |v| {
                v.active.provider = provider;
                v.lane = Some(key);
            },
            |rec| {
                let r = &mut rec.route;
                rec.previous_tries += r.tries.last().map_or(0, attempt_bytes);
                r.provider.clone_from(&lane.provider);
                r.tries.push(Attempt {
                    lane,
                    start,
                    ms: 0,
                    done: false,
                    result: ResultInfo::default(),
                });
            },
        );
    }
    pub(crate) fn priced(&mut self, tiers: Vec<RouteUsage>, handed_on: bool) {
        if handed_on {
            self.update(|_| {}, |r| r.route.usage.extend(tiers));
        } else {
            self.final_usage = tiers;
        }
    }
    pub fn end_attempt(&mut self, result: ResultInfo) {
        let Some(start) = self.attempting.take() else {
            return;
        };
        let ms = elapsed(start, self.trace.clock.now().as_millisecond());
        self.rested = result.rested;
        self.update(|v| v.lane = None, |r| end_try(&mut r.route, ms, result));
    }
    pub fn finish(mut self, result: ResultInfo) {
        if self.pending.is_some() {
            self.publish("", None);
        }
        self.close(Some(result));
    }
    fn close(&mut self, result: Option<ResultInfo>) {
        if self.closed {
            return;
        }
        self.closed = true;
        let now = self.trace.clock.now().as_millisecond();
        let mut state = self.trace.lock();
        let Some(live) = state.live.remove(&self.id) else {
            return;
        };
        state.busy.requests -= 1;
        state.busy.last_ms = Some(now);
        if live.active.agent == "codex" {
            state.busy.codex -= 1;
            state.busy.codex_last_ms = Some(now);
        }
        let changed = if self.routed || result.is_some() {
            let mut result = result.unwrap_or_else(|| {
                let (status, fail) = if std::thread::panicking() {
                    (500, Failure::Panic)
                } else {
                    (0, Failure::Gone)
                };
                ResultInfo {
                    status,
                    fail: Some(fail),
                    ..Default::default()
                }
            });
            state.totals.requests += 1;
            state.totals.rerouted += self.rerouted;
            state.totals.errors += u64::from(result.status >= 400 || result.fail.is_some());
            state.change(self.id, |rec| {
                let r = &mut rec.route;
                if let Some(start) = self.attempting {
                    end_try(r, elapsed(start, now), result.clone());
                } else if let Some(last) = r.tries.last_mut() {
                    merge_delivery(&mut last.result, &mut result);
                }
                if r.usage.is_empty() {
                    r.usage = std::mem::take(&mut self.final_usage);
                } else {
                    r.usage.append(&mut self.final_usage);
                }
                r.done = true;
                r.ms = elapsed(self.start, now);
                r.result = result;
            })
        } else if let Some(i) = state.records.iter().position(|r| r.route.id == self.id) {
            state.remove(i);
            state.seq += 1;
            true
        } else {
            false
        };
        self.notify(state, changed);
    }
}
// The last attempt owns wire facts. Finish can supply missing facts, but
// the HTTP status and error still belong to each stage independently.
fn merge_delivery(attempt: &mut ResultInfo, route: &mut ResultInfo) {
    for (sent, final_value) in [
        (&mut attempt.served, &mut route.served),
        (&mut attempt.tier_served, &mut route.tier_served),
    ] {
        if sent.is_empty() {
            sent.clone_from(final_value);
        } else {
            final_value.clone_from(sent);
        }
    }
    if attempt.ttft == 0 {
        attempt.ttft = route.ttft;
    } else {
        route.ttft = attempt.ttft;
    }
}
fn end_try(r: &mut Route, ms: u64, result: ResultInfo) {
    if let Some(t) = r.tries.last_mut() {
        t.done = true;
        t.ms = ms;
        t.result = result;
    }
}
impl Drop for Request {
    fn drop(&mut self) {
        self.close(None);
    }
}

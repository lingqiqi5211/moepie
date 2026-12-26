//! Same-route decisions only. Callers own the HTTP exchange and the clock.
mod body;
pub mod effort;
use body::{Body, History};
use std::borrow::Cow;
mod fields;
mod output;
mod refusal;
mod replay;
use output::{cap, fit_output};
pub use refusal::Parsed;
use replay::Once;
pub use replay::Replay;
pub mod learned;
pub mod prefill;
pub mod resume;

use crate::affinity::SealKind;
pub use fields::{RouteRequest, unforce};
pub use learned::{Fact, Table};
use moepie_protocol::{Protocol, array};
use serde_json::Value;

#[derive(Clone, Copy)]
pub struct Route<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub wire: Protocol,
    pub account: Option<&'a str>,
    /// Stable routing ID for an API key. Never the key's secret.
    pub key_id: Option<&'a str>,
}
impl<'a> Route<'a> {
    fn update_owner(self) -> Option<&'a str> {
        self.account.or(self.key_id)
    }
}
#[derive(Default, Clone, Copy)]
pub struct Sent<'a> {
    pub body: &'a [u8],
    /// Actual normalized header values, after Rules::betas.
    pub betas: &'a [String],
    pub levels: &'a [String],
    pub compact: bool,
    pub translated_turn: bool,
    pub resuming: bool,
    pub count_tokens: bool,
    /// Only the gateway can supply these provenance markers.
    pub filled: Option<&'a str>,
    /// Before protocol preparation, when it can convert enabled thinking to adaptive.
    pub before_adaptive: Option<&'a [u8]>,
    pub before_updates: Option<&'a [u8]>,
    pub checkpoint: bool,
    pub native_compaction: bool,
    /// Only if this model has no other usable API and none was not refused.
    pub chat_only: bool,
    pub none_refused: bool,
}
#[derive(Clone, Copy)]
pub struct Refusal<'a> {
    pub status: u16,
    pub message: &'a str,
}

pub const MAX_RETRIES: u8 = 12;
#[derive(Clone, Copy, Default)]
pub struct Budget {
    tries: u8,
    shapes: u8,
    thinking_removed: bool,
    caps: u8,
    floor: bool,
    room: bool,
    token: bool,
    plain: bool,
    reasoning: bool,
    compaction: bool,
    vertex: bool,
    tool_fallback: bool,
    rejected_levels: u8,
}
#[derive(Default)]
pub struct Decision {
    /// None means surface the original refusal, even if there is a fact to record.
    pub body: Option<Vec<u8>>,
    pub betas: Vec<String>,
    pub now: Vec<Fact>,
    pub on_success: Vec<Fact>,
    /// Pass the original sent bytes and this kind to Affinity::refused.
    pub seal: Option<SealKind>,
    /// Return the initial tools rejection when the speculative `none` also fails.
    pub restore_tools_error: bool,
    /// Append to the request-local replay list only when the retry is sent.
    pub replay: Replay,
    pub next: Budget,
}
fn remove(v: &mut Value, k: &str) -> bool {
    v.as_object_mut().and_then(|m| m.remove(k)).is_some()
}
use learned::headers;
/// Temporary channel failures only. A broad Shape classification cannot prove Endpoint.
pub fn endpoint(err: Refusal<'_>, alternate: bool) -> Option<Fact> {
    if !alternate || !matches!(err.status, 404 | 503) {
        return None;
    }
    err.parse().channel()
}
impl Parsed {
    pub(crate) fn channel(&self) -> Option<Fact> {
        if !matches!(self.status, 404 | 503) {
            return None;
        }
        let parsed = self;
        let s = parsed.text.to_ascii_lowercase();
        if ["no available channel", "无可用渠道", "没有可用渠道"]
            .iter()
            .any(|p| s.contains(p))
        {
            return Some(Fact::NoChannel);
        }
        (parsed.status == 404
            && parsed.missing_model
            && ["channel", "渠道", "分组", "under group"]
                .iter()
                .any(|p| s.contains(p)))
        .then_some(Fact::NoChannel)
    }
}
use resume::{foreign, unseal};

fn edits(r: Route<'_>, sent: Sent<'_>, err: &Parsed, v: &mut Value, d: &mut Decision) {
    let wire = r.wire;
    let msg = err.message();
    if wire == Protocol::Responses && foreign(msg) && unseal(v, sent, d) {
        return;
    }
    if !matches!(err.status, 400 | 422) {
        return;
    }
    if wire == Protocol::Chat
        && let Some(to) = fields::token(msg)
        && v.get(fields::opposite(to)).is_some()
    {
        if !d.next.token {
            d.next.token = true;
            d.now.push(Fact::Token(to));
        }
        return;
    }
    if fit_output(r, sent, err, v, d) {
        return;
    }
    if wire == Protocol::Messages && d.next.shapes < 3 {
        d.now = prefill::refused_shapes(v, msg, sent.betas);
        learned::bound(v, msg, &mut d.now);
        if !d.now.is_empty() {
            d.next.thinking_removed |= d.now.contains(&Fact::Shape(prefill::Shape::Thinking));
            d.next.shapes += 1;
            return;
        }
    }
    for fact in fields::refused(wire, v, err) {
        match fact {
            Fact::Sampling(_) if sent.translated_turn => d.now.push(fact),
            Fact::Optional(_) if wire == Protocol::Messages => (),
            _ => d.on_success.push(fact),
        }
    }
    if !d.now.is_empty() || !d.on_success.is_empty() {
        return;
    }
    if prefill::refused(msg) {
        if wire == Protocol::Gemini {
            d.body = prefill::gemini(sent.body, &sent);
        }
        if sent.translated_turn {
            d.now.push(Fact::Prefill);
        } else {
            d.on_success.push(Fact::Prefill);
        }
        return;
    }
    if err.status == 400 {
        if wire == Protocol::Responses
            && !d.next.plain
            && let Some(body) = sent.before_updates
            && msg.contains("configuration_update")
            && array(&v["input"])
                .iter()
                .any(|i| i["type"] == "configuration_update")
        {
            d.next.plain = true;
            d.replay.once = Some(Once::Rollback);
            d.body = resume::rollback(sent.body, body);
            d.on_success.push(Fact::NoUpdates);
            return;
        }
        if wire == Protocol::Chat
            && (d.next.tool_fallback && v["reasoning_effort"] == "none"
                || effort::tools(v, &sent, msg, d))
        {
            return;
        }
        d.now = effort::correct(v, wire, err, &sent, &mut d.replay);
        if wire == Protocol::Messages
            && d.now.contains(&Fact::Enabled)
            && (d.next.thinking_removed
                || d.next.caps > 0
                    && v["max_tokens"].as_u64().is_some_and(|n| n <= 1024)
                    && v["thinking"]["type"] != "adaptive")
        {
            d.now.clear();
        }
    }
}

/// Reapply only the matching facts to a fresh outbound body.
pub fn prepare<'a>(
    r: Route<'_>,
    request: Sent<'a>,
    facts: &[Fact],
) -> (Cow<'a, [u8]>, Vec<String>) {
    let mut body = Cow::Borrowed(request.body);
    if !facts.iter().any(|f| body::applicable(f, request)) {
        return (body, request.betas.to_vec());
    }
    if let Some(view) = Body::open(request.body, r.wire, History::known(facts)) {
        let mut v = view.before.clone();
        learned::apply(&mut v, r, facts, &request);
        if !request.count_tokens
            && let Some(n) = facts.iter().find_map(|f| {
                if let Fact::Output(n) = f {
                    Some(*n)
                } else {
                    None
                }
            })
        {
            cap(&mut v, r.wire, n, false);
        }
        if view.before != v
            && let Some(bytes) = view.encode(&v, facts)
        {
            body = Cow::Owned(bytes);
        }
    }
    if r.wire == Protocol::Gemini
        && facts.contains(&Fact::Prefill)
        && let Some(bytes) = prefill::gemini(&body, &request)
    {
        body = Cow::Owned(bytes);
    }
    (body, headers(request.betas, facts))
}

impl Budget {
    pub(crate) fn returning(room: Option<u64>, plain: bool, prior: &[Replay]) -> Self {
        let mut budget = Self {
            room: room.is_some(),
            plain,
            ..Self::default()
        };
        for edit in prior {
            match edit.once {
                Some(Once::Floor(_)) => budget.floor = true,
                Some(Once::Unseal(kind)) => {
                    budget.reasoning = true;
                    budget.compaction |= matches!(kind, SealKind::Compaction);
                }
                _ => (),
            }
        }
        budget
    }
    pub fn attempts(self) -> u8 {
        self.tries
    }
    /// Vertex's codec owns signature removal. The caller invokes this only for Vertex.
    pub fn vertex(&mut self, req: &mut RouteRequest, err: Refusal<'_>) -> bool {
        self.vertex_parsed(req, &err.parse())
    }
    fn retry_vertex<T>(&mut self, edit: impl FnOnce() -> Option<T>) -> Option<T> {
        if self.vertex || self.tries >= MAX_RETRIES {
            return None;
        }
        let changed = edit()?;
        self.vertex = true;
        self.tries += 1;
        Some(changed)
    }
    pub(crate) fn vertex_native(&mut self, body: &[u8], err: &Parsed) -> Option<Vec<u8>> {
        self.retry_vertex(|| {
            moepie_protocol::quirks::vertex::retry_calls(body, err.status, err.message())
        })
    }
    pub(crate) fn replay_vertex(&self, req: &mut RouteRequest) {
        if self.vertex {
            moepie_protocol::quirks::vertex::strip_call_signatures(&mut req.0);
        }
    }
    pub fn vertex_parsed(&mut self, req: &mut RouteRequest, err: &Parsed) -> bool {
        self.retry_vertex(|| {
            moepie_protocol::quirks::vertex::strip_refused(&mut req.0, err.status, err.message())
                .then_some(())
        })
        .is_some()
    }
    pub fn decide(self, r: Route<'_>, sent: Sent<'_>, err: Refusal<'_>) -> Decision {
        self.decide_parsed(r, sent, &err.parse())
    }
    pub fn decide_parsed(self, r: Route<'_>, sent: Sent<'_>, err: &Parsed) -> Decision {
        let stop = || Decision {
            next: self,
            ..Decision::default()
        };
        let relevant = matches!(err.status, 400 | 422)
            || r.wire == Protocol::Responses && foreign(err.message())
            || err.status < 500 && r.account.is_some();
        if err.status < 400 || !relevant {
            return stop();
        }
        let Some(view) = Body::open(sent.body, r.wire, History::refused(r, err)) else {
            return stop();
        };
        let exhausted = self.tries >= MAX_RETRIES;
        if exhausted || self.tool_fallback {
            let last = resume::finish(r, sent, err, &view.before, stop());
            if exhausted || last.restore_tools_error {
                return last;
            }
        }
        let mut v = view.before.clone();
        let mut d = stop();
        edits(r, sent, err, &mut v, &mut d);
        let mut facts = d.now.clone();
        // The immediate retry turns reasoning on even if only one off level
        // was refused. Future requests may still use the other level.
        if matches!(r.wire, Protocol::Chat | Protocol::Responses)
            && matches!(facts.as_slice(), [Fact::Level(e)] if matches!(e.as_str(), "none"|"minimal"))
        {
            facts.push(Fact::Off);
        }
        learned::exclude(&mut facts, &mut d.next.rejected_levels);
        learned::apply(&mut v, r, &facts, &sent);
        learned::apply(&mut v, r, &d.on_success, &sent);
        d.betas = headers(sent.betas, &d.now);
        if v != view.before {
            d.body = view.encode(&v, if d.on_success.is_empty() { &d.now } else { &[] });
            if d.body.is_none() {
                return stop();
            }
        } else if d.betas != sent.betas {
            d.body = Some(sent.body.to_vec());
        } else if d.body.is_none() || d.body.as_deref() == Some(sent.body) {
            return resume::finish(r, sent, err, &view.before, stop());
        }
        d.replay.facts = facts;
        d.replay.facts.extend_from_slice(&d.on_success);
        if let Some(kind) = d.seal {
            d.replay.once = Some(Once::Unseal(kind));
        }
        d.next.tries += 1;
        d
    }
}

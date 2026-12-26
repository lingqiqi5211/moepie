//! Same-route decisions only. Callers own the HTTP exchange and the clock.
pub mod effort;
mod fields;
pub mod learned;
pub mod prefill;
pub mod resume;

use crate::affinity::SealKind;
pub use fields::unforce;
pub use learned::{Fact, Table};
use moepie_core::outage::{token_floor, with_token_floor};
use moepie_protocol::{
    Protocol, array,
    quirks::{Options, Rules},
    string,
};
use serde_json::Value;

#[derive(Clone, Copy)]
pub struct Route<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub wire: Protocol,
    pub account: Option<&'a str>,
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
    pub next: Budget,
}
fn remove(v: &mut Value, k: &str) -> bool {
    v.as_object_mut().and_then(|m| m.remove(k)).is_some()
}
use learned::headers;
/// Use the existing protocol capper on the limit and its dependent budget only.
/// Reapplying all the vendor transformations here could undo a previous retry.
fn cap(v: &mut Value, wire: Protocol, n: u64, fill: bool) {
    let keys: &[&str] = match wire {
        Protocol::Chat => &["max_tokens", "max_completion_tokens"],
        Protocol::Responses => &["max_output_tokens"],
        Protocol::Messages => &["max_tokens", "thinking"],
        Protocol::Gemini => &["generationConfig"],
    };
    if wire == Protocol::Gemini
        && fill
        && v["generationConfig"]["maxOutputTokens"].is_null()
        && (v.get("generationConfig").is_none() || v["generationConfig"].is_object())
    {
        v["generationConfig"]["maxOutputTokens"] = n.into();
        return;
    }
    let mut limits = serde_json::Map::new();
    for &k in keys {
        if let Some(value) = v.get(k) {
            limits.insert(k.into(), value.clone());
        }
    }
    let options = Options {
        output: Some(n),
        translated: fill && wire != Protocol::Messages,
        ..Options::default()
    };
    let b = Rules::new("", "", "").body(wire, serde_json::to_vec(&limits).unwrap(), options);
    if let Ok(result) = serde_json::from_slice::<Value>(&b) {
        for &k in keys {
            if let Some(value) = result.get(k) {
                v[k] = value.clone();
            }
        }
    }
}
fn output(v: &Value, wire: Protocol) -> u64 {
    let n = |s: &str| v[s].as_u64().unwrap_or_default();
    match wire {
        Protocol::Chat => n("max_tokens").max(n("max_completion_tokens")),
        Protocol::Messages => n("max_tokens"),
        Protocol::Responses => n("max_output_tokens"),
        Protocol::Gemini => v["generationConfig"]["maxOutputTokens"]
            .as_u64()
            .unwrap_or_default(),
    }
}
fn digits(s: &str) -> Option<u64> {
    s.trim_start()
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}
fn reply_left(s: &str) -> Option<u64> {
    let (window, prompt) = if let Some((_, tail)) = s.split_once("maximum context length is ") {
        let (w, t) = tail.split_once(" tokens")?;
        let t = &t[..t.floor_char_boundary(260.min(t.len()))];
        let p = if let Some((a, b)) = t.split_once(" in the messages, ") {
            if !b.contains(" in the completion)") {
                return None;
            }
            a.rsplit_once('(')?.1.parse().ok()?
        } else {
            digits(
                t.split_once("your prompt contains at least ")?
                    .1
                    .split_once(" input tokens")?
                    .0,
            )?
        };
        (w.parse::<u64>().ok()?, p)
    } else {
        let (_, tail) = s.split_once("input length and ")?;
        let (field, math) = tail.split_once(" exceed context limit:")?;
        if !field.contains("max_tokens") {
            return None;
        }
        let (p, rest) = math.split_once('+')?;
        (digits(rest.split_once('>')?.1)?, p.trim().parse().ok()?)
    };
    (prompt > 0 && prompt < window).then(|| window - prompt)
}
const LIMIT_WORDS: &[&str] = &[
    "max_output_tokens",
    "max_completion_tokens",
    "max_tokens",
    "maxoutputtokens",
];
fn stated(s: &str, asked: u64) -> Option<u64> {
    fn least(t: &str, asked: u64) -> Option<u64> {
        let mut previous: Option<usize> = None;
        let mut end = 0;
        t.split(|c: char| !c.is_ascii_digit())
            .filter_map(|n| {
                let prefix = &t[..end.min(t.len())];
                let after = end + n.len();
                let suffix = &t[after..];
                end = after + suffix.chars().next().map_or(0, char::len_utf8);
                if !(3..=9).contains(&n.len()) {
                    return None;
                }
                let label = prefix.trim_end_matches(|c: char| !c.is_alphanumeric());
                // A bare code can follow a cap as in “8192 (2013)”. The
                // requested amount in “200000 (8192)” is not itself a cap.
                let trailing_code = previous.is_some_and(|at| {
                    prefix[at..].trim_start_matches(')').trim() == "("
                        && suffix.trim_start().starts_with(')')
                });
                if trailing_code
                    || ["error", "code", "status", "http", "request id", "错误码"]
                        .iter()
                        .any(|w| label.ends_with(w))
                {
                    return None;
                }
                let cap = n.parse::<u64>().ok().filter(|n| *n >= 512 && *n < asked)?;
                previous = Some(after);
                Some(cap)
            })
            .min()
    }
    LIMIT_WORDS
        .iter()
        .flat_map(|k| s.match_indices(k).map(|(at, w)| at + w.len()))
        .filter_map(|end| {
            least(
                &s[end..s.floor_char_boundary((end + 120).min(s.len()))],
                asked,
            )
            .or_else(|| {
                least(
                    &s[s.ceil_char_boundary(end.saturating_sub(120))..end],
                    asked,
                )
            })
        })
        .min()
}

fn fit_output(
    r: Route<'_>,
    request: Sent<'_>,
    err: Refusal<'_>,
    v: &mut Value,
    d: &mut Decision,
) -> bool {
    if request.count_tokens {
        return false;
    }
    let s = err.message.to_ascii_lowercase();
    if let Some(n) = reply_left(&s) {
        if d.next.room || n < 8192 {
            return false;
        }
        d.next.room = true;
        cap(v, r.wire, n, true);
        return true;
    }
    if let Some(n) = token_floor(&s) {
        if !d.next.floor && err.status == 400 {
            d.body = with_token_floor(request.body, n);
            d.next.floor = d.body.is_some();
        }
        return true;
    }
    if !LIMIT_WORDS.iter().any(|k| s.contains(k)) {
        return false;
    }
    if d.next.caps < 2
        && let Some(n) = stated(&s, output(v, r.wire))
    {
        cap(v, r.wire, n, false);
        d.next.caps += 1;
        d.now.push(Fact::Output(n));
        return true;
    }
    if let Some(k) = request.filled
        && matches!(
            (r.wire, k),
            (Protocol::Chat, "max_tokens" | "max_completion_tokens")
                | (Protocol::Responses, "max_output_tokens")
        )
        && remove(v, k)
    {
        d.now.push(Fact::Filled);
        return true;
    }
    false
}

/// Temporary channel failures only. A broad Shape classification cannot prove Endpoint.
pub fn endpoint(err: Refusal<'_>, alternate: bool) -> Option<Fact> {
    if !alternate || !matches!(err.status, 404 | 503) {
        return None;
    }
    let s = effort::text(err.message).to_ascii_lowercase();
    if ["no available channel", "无可用渠道", "没有可用渠道"]
        .iter()
        .any(|p| s.contains(p))
    {
        return Some(Fact::NoChannel);
    }
    let v = fields::embedded(err.message)?;
    let e = &v["error"];
    (err.status == 404
        && (e["code"] == "model_not_found" || e["type"] == "model_not_found")
        && ["channel", "渠道", "分组", "under group"]
            .iter()
            .any(|p| string(&e["message"]).to_ascii_lowercase().contains(p)))
    .then_some(Fact::NoChannel)
}

use resume::{foreign, unseal};

fn edits(r: Route<'_>, sent: Sent<'_>, err: Refusal<'_>, v: &mut Value, d: &mut Decision) {
    let wire = r.wire;
    let text = effort::text(err.message);
    let msg = text.as_ref();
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
    if fit_output(
        r,
        sent,
        Refusal {
            message: msg,
            ..err
        },
        v,
        d,
    ) {
        return;
    }
    if wire == Protocol::Messages && d.next.shapes < 3 {
        d.now = prefill::refused_shapes(v, msg, sent.betas);
        learned::bound(v, msg, &mut d.now);
        if !d.now.is_empty() {
            d.next.shapes += 1;
            return;
        }
    }
    for fact in fields::refused(wire, v, err.message) {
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
            d.body = resume::rollback(sent.body, body);
            d.on_success.push(Fact::NoUpdates);
            return;
        }
        if wire == Protocol::Chat && effort::tools(v, &sent, msg, d) {
            return;
        }
        if let Some(by_param) = effort::targeted(err.message) {
            d.now = effort::correct(v, wire, msg, &sent, by_param);
        }
    }
}

/// Reapply only the matching facts to a fresh outbound body.
pub fn prepare(r: Route<'_>, request: Sent<'_>, facts: &[Fact]) -> (Vec<u8>, Vec<String>) {
    let mut body = request.body.to_vec();
    if let Ok(mut v @ Value::Object(_)) = serde_json::from_slice(&body) {
        let origins = learned::Origins::track(&mut v);
        let old = v.clone();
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
        learned::apply(&mut v, r, facts, &request);
        if old != v {
            body = encode(&origins, request.body, &old, &v, facts).unwrap_or(body);
        }
    }
    if r.wire == Protocol::Gemini && facts.contains(&Fact::Prefill) {
        body = prefill::gemini(&body, &request).unwrap_or(body);
    }
    (body, headers(request.betas, facts))
}

fn encode(
    origins: &learned::Origins,
    raw: &[u8],
    old: &Value,
    new: &Value,
    facts: &[Fact],
) -> Option<Vec<u8>> {
    if let [Fact::Token(to)] = facts
        && let Some(renamed) = learned::rename(raw, to)
    {
        return Some(renamed);
    }
    origins.encode(raw, old, new)
}

impl Budget {
    pub fn attempts(self) -> u8 {
        self.tries
    }
    /// Vertex's codec owns signature removal. The caller invokes this only for Vertex.
    pub fn vertex(&mut self, req: &mut moepie_protocol::ir::Request, err: Refusal<'_>) -> bool {
        if self.vertex
            || self.tries >= MAX_RETRIES
            || !moepie_protocol::quirks::vertex::strip_refused(req, err.status, err.message)
        {
            return false;
        }
        self.vertex = true;
        self.tries += 1;
        true
    }
    pub fn decide(self, r: Route<'_>, sent: Sent<'_>, err: Refusal<'_>) -> Decision {
        let stop = || Decision {
            next: self,
            ..Decision::default()
        };
        if err.status < 400 {
            return stop();
        }
        let Ok(mut v @ Value::Object(_)) = serde_json::from_slice(sent.body) else {
            return stop();
        };
        let exhausted = self.tries >= MAX_RETRIES;
        if exhausted || self.tool_fallback {
            let last = resume::finish(r, sent, err, &v, stop());
            if exhausted || last.restore_tools_error {
                return last;
            }
        }
        let origins = learned::Origins::track(&mut v);
        let before = v.clone();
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
        if v != before || d.betas != sent.betas {
            d.body = if v == before {
                Some(sent.body.to_vec())
            } else {
                encode(
                    &origins,
                    sent.body,
                    &before,
                    &v,
                    if d.on_success.is_empty() { &d.now } else { &[] },
                )
            };
        }
        if d.body.is_none() || d.body.as_deref() == Some(sent.body) && d.betas == sent.betas {
            return resume::finish(r, sent, err, &before, stop());
        }
        d.next.tries += 1;
        d
    }
}

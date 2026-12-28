//! Thread updates and interrupted replies. The caller owns framing. Echo merges per-attempt counters.
use super::{
    Budget, Decision, Fact, Refusal, Route, Sent,
    effort::{self, LEVELS},
    learned::digest,
    prefill,
};
use moepie_protocol::{
    Protocol,
    ir::{Event, Usage},
    quirks::Rules,
};
use moepie_protocol::{string, vendor::Vendor};
use serde_json::value::{RawValue, to_raw_value};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};

#[derive(Default)]
pub struct Cut<'a> {
    pub text: &'a str,
    pub thinking: &'a str,
    pub tool_started: bool,
    pub cancelled: bool,
    pub status: u16,
    pub code: &'a str,
    pub retries: u8,
    pub refused: bool,
    /// Total through the interrupted attempt, including earlier continuations.
    pub usage: Usage,
}

pub struct Resume {
    pub body: Vec<u8>,
    pub echo: Echo,
    /// DeepSeek prefix requests go through the beta API root.
    pub beta: bool,
}

/// Use the successful attempt's exact outbound body, before any continuation turn.
pub fn plan(rules: Rules<'_>, wire: Protocol, original: &[u8], cut: Cut<'_>) -> Option<Resume> {
    if cut.tool_started
        || cut.cancelled
        || cut.refused
        || cut.retries >= 2
        || !cut.code.is_empty()
        || matches!(cut.status, 400 | 404 | 422)
        || cut.text.is_empty() && cut.thinking.is_empty()
    {
        return None;
    }
    let text = cut.text.trim_end();
    let body = match wire {
        Protocol::Chat => {
            let mode = rules.prefill()?;
            let mut turn = json!({"role":"assistant", "content":text, (mode):true});
            if !cut.thinking.is_empty() {
                turn["reasoning_content"] = cut.thinking.into();
            }
            super::body::append(original, wire, &turn)?
        }
        // Messages cannot replay unsigned thinking. Ask anew if that was all.
        Protocol::Messages if text.is_empty() => original.to_vec(),
        Protocol::Messages => super::body::append(
            original,
            wire,
            &json!({"role":"assistant","content":[{"type":"text","text":text}]}),
        )?,
        _ => return None,
    };
    Some(Resume {
        body,
        beta: wire == Protocol::Chat && rules.prefill() == Some("prefix"),
        echo: Echo {
            prefix: text.into(),
            matched: 0,
            prior: cut.usage,
            total: cut.usage,
        },
    })
}

pub enum End {
    Final,
    Retry,
}

pub struct Echo {
    prefix: String,
    matched: usize,
    prior: Usage,
    total: Usage,
}

impl Echo {
    /// Hold a possible prefix across events, release it in full on a mismatch.
    /// Compare each byte only once even when the vendor sends single characters.
    pub fn text(&mut self, chunk: &str) -> String {
        let rest = &self.prefix[self.matched..];
        if rest.len() > chunk.len() && rest.starts_with(chunk) {
            self.matched += chunk.len();
            return String::new();
        }
        let out = match chunk.strip_prefix(rest) {
            Some(s) => s.to_owned(),
            None => [&self.prefix[..self.matched], chunk].concat(),
        };
        self.prefix.clear();
        self.matched = 0;
        out
    }

    /// A second cut discards unconfirmed echo bytes. Only a final end
    /// (including giving up) releases the pending text to the client.
    pub fn end(&mut self, end: End) -> Option<Event> {
        if matches!(end, End::Retry) {
            self.matched = 0;
        }
        let pending = self.prefix[..self.matched].to_owned();
        self.prefix.clear();
        self.matched = 0;
        (!pending.is_empty()).then_some(Event::Text(pending))
    }
    pub fn usage(&self) -> Usage {
        self.total
    }
    pub(crate) fn accumulate(&mut self, snapshot: Usage) -> Usage {
        fn add(previous: Option<u64>, current: Option<u64>) -> Option<u64> {
            current.map(|n| previous.unwrap_or_default().saturating_add(n))
        }
        let p = self.prior;
        self.total.update(Usage {
            input: add(p.input, snapshot.input),
            output: add(p.output, snapshot.output),
            cache_read: add(p.cache_read, snapshot.cache_read),
            cache_write: add(p.cache_write, snapshot.cache_write),
            cache_write_1h: add(p.cache_write_1h, snapshot.cache_write_1h),
            reasoning: add(p.reasoning, snapshot.reasoning),
            deferred: snapshot.deferred.map(|d| d.after(p.deferred)),
            cache_unknown: snapshot.cache_unknown,
        });
        self.total
    }
    pub fn filter(&mut self, event: Event) -> impl Iterator<Item = Event> {
        let pair = match event {
            Event::ThinkingStart
            | Event::Thinking(_)
            | Event::Signature(_)
            | Event::Redacted(_) => [None, None],
            Event::Text(s) => [
                Some(self.text(&s))
                    .filter(|s| !s.is_empty())
                    .map(Event::Text),
                None,
            ],
            Event::Start(_) => [None, None],
            Event::Usage(snapshot) => [None, Some(Event::Usage(self.accumulate(snapshot)))],
            other => [self.end(End::Final), Some(other)],
        };
        pair.into_iter().flatten()
    }
}

use super::SealKind;
pub(super) fn foreign(s: &str) -> bool {
    let s = s.to_ascii_lowercase().replace('_', " ");
    s.contains("invalid encrypted content")
        || s.contains("invalid encrypted summary")
        || s.match_indices("encrypted content").any(|(at, phrase)| {
            let (left, right) = (&s[..at], &s[at + phrase.len()..]);
            ["could not verify", "could not decrypt"]
                .iter()
                .any(|p| left.rsplit_once(p).is_some_and(|(_, t)| t.len() <= 40))
                || ["could not be verified", "could not be decrypted"]
                    .iter()
                    .any(|p| right.find(p).is_some_and(|i| i <= 80))
        })
}
pub(super) fn unseal(v: &mut Value, request: Sent<'_>, d: &mut Decision) -> bool {
    let Some(items) = v.get_mut("input").and_then(Value::as_array_mut) else {
        return false;
    };
    let n = items.len();
    if !d.next.reasoning {
        d.next.reasoning = true;
        items.retain(|i| i["type"] != "reasoning");
        if items.len() != n {
            d.seal = Some(SealKind::Reasoning);
            return true;
        }
    }
    let compact = |i: &Value| matches!(string(&i["type"]), "compaction" | "compaction_summary");
    if !d.next.compaction
        && !request.native_compaction
        && !request.checkpoint
        && items
            .iter()
            .any(|i| compact(i) && !string(&i["encrypted_content"]).is_empty())
    {
        d.next.compaction = true;
        items.retain(|i| !compact(i));
        d.seal = Some(SealKind::Compaction);
        return true;
    }
    false
}

/// No extra send is allowed here. The last response can still carry evidence.
pub(super) fn finish(
    r: Route<'_>,
    sent: Sent<'_>,
    err: &super::Parsed,
    v: &Value,
    mut d: Decision,
) -> Decision {
    let msg = &err.text;
    if r.wire == Protocol::Chat
        && err.status == 400
        && d.next.tool_fallback
        && v["reasoning_effort"] == "none"
        && effort::refuses_off(err)
    {
        d.restore_tools_error = true;
        d.now.push(Fact::Off);
    } else if sent.resuming
        && matches!(r.wire, Protocol::Chat | Protocol::Messages)
        && matches!(err.status, 400 | 422)
        && prefill::refused(msg)
        && moepie_protocol::array(&v["messages"])
            .last()
            .is_some_and(|m| m["role"] == "assistant")
    {
        d.now.push(Fact::Prefill);
    } else if let Some(f) = effort::account_for(r, err, effort::sent(r.wire, v), sent.levels) {
        d.now.push(f);
    }
    d
}

impl Budget {
    /// Only for a held failure before any downstream content. The stream
    /// observer must supply the status carried by the event, when present.
    pub fn stream(
        self,
        r: Route<'_>,
        sent: Sent<'_>,
        err: Refusal<'_>,
        named: Option<u16>,
    ) -> Decision {
        self.stream_parsed(r, sent, err.parse(), named)
    }
    pub fn stream_parsed(
        self,
        r: Route<'_>,
        sent: Sent<'_>,
        mut parsed: super::Parsed,
        named: Option<u16>,
    ) -> Decision {
        // An unnamed 502 can be a vendor refusal. Explicit failure statuses win.
        let mut stop = Decision {
            next: self,
            ..Decision::default()
        };
        if !matches!(parsed.status, 400 | 502) || named.is_some_and(|n| n != 400) {
            return stop;
        }
        if r.wire == Protocol::Responses && foreign(&parsed.text)
            || (r.wire == Protocol::Messages || sent.translated_turn)
                && effort::needs_enabled(&parsed.text)
        {
            parsed.status = 400;
            return self.decide_parsed(r, sent, &parsed);
        }
        if let Some(view) = super::Body::open(sent.body, r.wire, super::History::Opaque) {
            let level = effort::sent(r.wire, &view.before);
            if effort::stream_for(&parsed, level, named)
                || self.tool_fallback && effort::refuses_off(&parsed)
            {
                parsed.status = 400;
                return self.decide_parsed(r, sent, &parsed);
            }
            if !matches!(level, "none" | "minimal" | "") {
                parsed.status = 400;
                stop.now
                    .extend(effort::account_for(r, &parsed, level, sent.levels));
            }
        }
        stop
    }
}

/// The original is evidence of gateway ownership. Undo only our inserted
/// updates on the latest sent body so earlier edits cannot be resurrected.
pub(super) fn rollback(current: &[u8], original: &[u8]) -> Option<Vec<u8>> {
    let plain: Value = serde_json::from_slice(original).ok()?;
    let mut old: Value = serde_json::from_slice(current).ok()?;
    let origins = super::learned::Origins::track(&mut old);
    let mut v = old.clone();
    let level = effort::sent(Protocol::Responses, &old);
    v["input"]
        .as_array_mut()?
        .retain(|item| item["type"] != "configuration_update");
    v["reasoning"]["effort"] = if plain["reasoning"]["effort"] == "ultra" && level == "max" {
        "ultra"
    } else {
        level
    }
    .into();
    let result = origins.encode(current, &old, &v)?;
    if serde_json::from_slice::<Value>(&result).ok()? == plain {
        Some(original.to_vec())
    } else {
        Some(result)
    }
}

/// A thread contains only digests, insertion positions and known effort names.
#[derive(Default)]
pub struct Threads(VecDeque<Thread>);
struct Thread {
    key: [u8; 32],
    base: String,
    n: usize,
    sum: [u8; 32],
    updates: Vec<(usize, String)>,
    at: i64,
}
impl Thread {
    fn current(&self) -> &str {
        self.updates.last().map_or(&self.base, |(_, s)| s)
    }
    fn change(&mut self, items: &[Turn], e: &str) {
        if self.current() == e {
            return;
        }
        let at = items
            .iter()
            .enumerate()
            .skip(self.n)
            .find(|(_, v)| v.role == "user" && matches!(string(&v.kind), "" | "message"))
            .map_or(items.len(), |(i, _)| i);
        if self.updates.last().is_some_and(|(i, _)| *i == at) {
            self.updates.pop();
        }
        if self.current() != e {
            self.updates.push((at, e.into()));
        }
    }
    fn render(&self, raw: BTreeMap<String, &RawValue>, items: Vec<&RawValue>) -> Option<Vec<u8>> {
        if self.updates.is_empty() {
            return None;
        }
        let mut fields = raw;
        let mut list = items;
        let updates: Vec<_> = self
            .updates
            .iter()
            .map(|(_, e)| {
                let level = if e == "ultra" { "max" } else { e.as_str() };
                to_raw_value(&json!({"type":"configuration_update","reasoning":{"effort":level}}))
                    .ok()
            })
            .collect::<Option<_>>()?;
        for ((at, _), item) in self.updates.iter().zip(&updates).rev() {
            list.insert(*at, item);
        }
        let input = to_raw_value(&list).ok()?;
        let mut reasoning: BTreeMap<String, &RawValue> =
            serde_json::from_str(fields.get("reasoning")?.get()).ok()?;
        let base = to_raw_value(&self.base).ok()?;
        reasoning.insert("effort".into(), &base);
        let reason = to_raw_value(&reasoning).ok()?;
        fields.insert("reasoning".into(), &reason);
        fields.insert("input".into(), &input);
        serde_json::to_vec(&fields).ok()
    }
}
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct Turn {
    role: Value,
    #[serde(rename = "type")]
    kind: Value,
}
pub struct Update<'a> {
    pub route: Route<'a>,
    pub conversation: &'a str,
    pub vendor: Vendor,
    pub enabled: bool,
}
impl Threads {
    /// Call only when NoUpdates is absent. Keep the original for an exact rollback.
    pub fn prepare(&mut self, ctx: Update<'_>, body: &[u8], now: i64) -> Option<Vec<u8>> {
        let r = ctx.route;
        if !ctx.enabled
            || r.wire != Protocol::Responses
            || !matches!(
                (r.account, ctx.vendor),
                (None, Vendor::OpenAi) | (Some(_), Vendor::Codex)
            )
            || !r
                .model
                .rsplit('/')
                .next()?
                .to_ascii_lowercase()
                .starts_with("gpt-6")
        {
            return None;
        }
        let raw: BTreeMap<String, &RawValue> = serde_json::from_slice(body).ok()?;
        let list: Vec<&RawValue> = serde_json::from_str(raw.get("input")?.get()).ok()?;
        let items: Vec<Turn> = list
            .iter()
            .map(|i| serde_json::from_str(i.get()).unwrap_or_default())
            .collect();
        let mut v = json!({});
        for name in ["reasoning", "prompt_cache_key", "truncation"] {
            if let Some(field) = raw.get(name) {
                v[name] = serde_json::from_str(field.get()).ok()?;
            }
        }
        let key = digest(
            [
                ctx.conversation,
                string(&v["prompt_cache_key"]),
                r.provider,
                r.update_owner().unwrap_or_default(),
                r.model,
            ]
            .into_iter()
            .map(str::as_bytes),
        );
        self.0.retain(|t| now.saturating_sub(t.at) <= 86_400_000);
        let old = self
            .0
            .iter()
            .position(|t| t.key == key)
            .and_then(|i| self.0.remove(i));
        let e = string(&v["reasoning"]["effort"]);
        let rank = |s: &str| LEVELS.iter().position(|l| *l == s);
        if items.is_empty()
            || rank(e)? == 0
            || raw.contains_key("previous_response_id")
            || raw.contains_key("context_management")
            || v["truncation"] == "auto"
            || items.iter().any(|i| i.kind == "configuration_update")
        {
            return None;
        }
        let sum = |n| digest(list.iter().take(n).map(|i| i.get().as_bytes()));
        let n = items.len();
        let mut t = old
            .filter(|t| {
                t.n <= n && rank(e) <= rank(&t.base) && sum(t.n) == t.sum && t.updates.len() < 128
            })
            .unwrap_or_else(|| Thread {
                key,
                base: e.into(),
                n,
                sum: [0; 32],
                updates: vec![],
                at: now,
            });
        t.change(&items, e);
        t.n = n;
        t.sum = sum(n);
        t.at = now;
        let result = t.render(raw, list);
        if self.0.len() == super::learned::LIMIT {
            self.0.pop_front();
        }
        self.0.push_back(t);
        result
    }
}

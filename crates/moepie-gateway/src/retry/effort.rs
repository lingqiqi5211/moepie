//! Account capability reports and per-protocol reasoning corrections.
use super::learned::digest;
use super::{Fact, Refusal, Route, Sent, fields, remove};
use moepie_core::catalog::nearest_effort;
use moepie_protocol::{Protocol, array, string, vendor::Vendor};
use serde_json::{Value, json};
use std::collections::VecDeque;

pub(super) const LEVELS: &[&str] = &[
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];

pub(super) fn tools(v: &mut Value, sent: &Sent<'_>, msg: &str, d: &mut super::Decision) -> bool {
    let msg = msg.to_ascii_lowercase();
    if d.next.tool_fallback && v["reasoning_effort"] == "none" && levels(&msg) {
        d.restore_tools_error = true;
        d.now.push(Fact::Off);
        return true;
    }
    if !sent.chat_only
        || sent.none_refused
        || d.next.tool_fallback
        || v["reasoning_effort"] == "none"
        || array(&v["tools"]).is_empty()
    {
        return false;
    }
    let Some((_, tail)) = msg.split_once("tools with reasoning_effort are not supported") else {
        return false;
    };
    if !tail
        .split_once("reasoning_effort to ")
        .is_some_and(|(_, e)| e.trim_start_matches(['\'', '"', '`']).starts_with("none"))
    {
        return false;
    }
    d.next.tool_fallback = true;
    v["reasoning_effort"] = "none".into();
    true
}

fn off(e: &str) -> bool {
    matches!(e, "none" | "minimal")
}
fn update(v: &Value) -> Option<usize> {
    array(&v["input"]).iter().rposition(|i| {
        i["type"] == "configuration_update" && !string(&i["reasoning"]["effort"]).is_empty()
    })
}
pub fn sent(wire: Protocol, v: &Value) -> &str {
    match wire {
        Protocol::Chat => string(&v["reasoning_effort"]),
        Protocol::Responses => update(v).map_or_else(
            || string(&v["reasoning"]["effort"]),
            |i| string(&v["input"][i]["reasoning"]["effort"]),
        ),
        Protocol::Messages if v["thinking"]["type"] == "disabled" => "none",
        Protocol::Messages => string(&v["output_config"]["effort"]),
        Protocol::Gemini => string(&v["generationConfig"]["thinkingConfig"]["thinkingLevel"]),
    }
}
fn set(v: &mut Value, wire: Protocol, e: &str) {
    match wire {
        Protocol::Chat => v["reasoning_effort"] = e.into(),
        Protocol::Responses => {
            if let Some(i) = update(v) {
                v["input"][i]["reasoning"]["effort"] = e.into();
            } else if v["reasoning"].is_null() || v["reasoning"].is_object() {
                v["reasoning"]["effort"] = e.into();
            }
        }
        Protocol::Messages => {
            if v["thinking"]["type"] == "disabled" {
                remove(v, "thinking");
            } else if v["output_config"].is_object() {
                v["output_config"]["effort"] = e.into();
            }
        }
        Protocol::Gemini => {
            if v["generationConfig"]["thinkingConfig"].is_object() {
                v["generationConfig"]["thinkingConfig"]["thinkingLevel"] = e.into();
            }
        }
    }
}
fn names(s: &str) -> bool {
    s.replace(['.', ' ', '_', '-'], "")
        .contains("reasoningeffort")
}
fn quoted(s: &str) -> impl Iterator<Item = &str> {
    s.split(['\'', '"', '`']).skip(1).step_by(2)
}

/// Account restrictions never authorize downgrading an explicit high effort.
pub fn account(r: Route<'_>, err: Refusal<'_>, e: &str, levels: &[String]) -> Option<Fact> {
    r.account?;
    if !(400..500).contains(&err.status)
        || !LEVELS.contains(&e)
        || !levels.is_empty() && !levels.iter().any(|l| l == e)
    {
        return None;
    }
    let lower = err.message.to_ascii_lowercase();
    if let Some(v) = fields::embedded(&lower) {
        let param = v["error"]["param"]
            .as_str()
            .or_else(|| v["param"].as_str())
            .unwrap_or_default();
        if !param.is_empty() && !names(param) {
            return None;
        }
    }
    if let Some((_, s)) = lower.split_once("unsupported value")
        && let Some((value, _)) = s.split_once(" is not supported")
    {
        if value
            .trim_start_matches(':')
            .trim()
            .trim_matches(['\'', '"', '`'])
            != e
        {
            return None;
        }
    } else if !names(&lower)
        || ![
            "not supported",
            "unsupported",
            "not available",
            "isn't available",
            "not allowed",
            "invalid value",
            "upgrade",
            "your plan",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        return None;
    }
    let mut takes = vec![];
    if let Some((_, values)) = lower.split_once("supported values are") {
        for level in quoted(values.split('.').next()?) {
            if LEVELS.contains(&level) && !takes.iter().any(|l| l == level) {
                takes.push(level.into());
            }
        }
    }
    Some(Fact::Account {
        refused: vec![e.into()],
        takes,
    })
}
fn levels(s: &str) -> bool {
    let mut words = fields::words(s).into_iter();
    while let Some(w) = words.next() {
        if w == "low" && matches!(words.next(), Some("medium" | "high")) {
            return true;
        }
    }
    false
}
fn denied(s: &str) -> bool {
    ["unsupported", "invalid", "not supported", "expected one of"]
        .iter()
        .any(|w| s.contains(w))
}
fn mentions(s: &str, e: &str) -> bool {
    quoted(s).any(|q| q.trim_end_matches('\\') == e)
}
/// The stream observer supplies the status named inside the event, if any.
pub fn stream(err: Refusal<'_>, e: &str, named: Option<u16>) -> bool {
    let s = err.message.to_ascii_lowercase();
    off(e)
        && matches!(err.status, 400 | 502)
        && named.is_none_or(|n| n == 400)
        && levels(&s)
        && denied(&s)
        && (names(&s)
            || s.replace(['.', ' ', '_', '-'], "")
                .contains("thinkinglevel")
            || s.contains("thinking mode")
            || mentions(&s, e))
}
fn always(s: &str) -> bool {
    [
        "always engages in thinking",
        "thinking cannot be disabled",
        "thinking can't be disabled",
        "thinking can not be turned off",
        "does not support disabled thinking mode",
        "thinking.type `disabled` is not supported",
        "始终思考",
        "始终开启思考",
        "思考不可关闭",
        "思考无法关闭",
        "思考不能关闭",
    ]
    .iter()
    .any(|p| s.contains(p))
        || s.contains("enable_thinking") && s.contains("restricted to true")
        || s.contains("requires adaptive thinking")
            && s.contains("disabled")
            && s.contains("not allowed")
}
fn gemini(s: &str, e: &str) -> bool {
    let s = s.replace('_', " ");
    !e.is_empty()
        && (s.contains(&format!("thinking level {e} is not supported"))
            || s.contains(&format!(
                "thinking level is unsupported: thinking level {e}"
            )))
}
fn enable(v: &mut Value) {
    if matches!(string(&v["thinking"]["type"]), "enabled" | "adaptive") {
        return;
    }
    let n = v["max_tokens"].as_u64().unwrap_or_default();
    if n <= 1024 {
        v["max_tokens"] = (1024 + n.max(1)).into();
    }
    for k in ["temperature", "top_p", "top_k"] {
        remove(v, k);
    }
    v["thinking"] = json!({"type":"enabled","budget_tokens":1024});
}
fn mandatory(v: &mut Value) {
    if v["reasoning_effort"] == "none" {
        remove(v, "reasoning_effort");
    }
    if let Some(r) = v.get_mut("reasoning").and_then(Value::as_object_mut) {
        let n = r.len();
        if r.get("effort").is_some_and(|x| x == "none") {
            r.remove("effort");
        }
        if r.get("enabled").is_some_and(|x| x == false) {
            r.remove("enabled");
        }
        if n > 0 && r.is_empty() {
            remove(v, "reasoning");
        }
    }
}
fn on(ls: &[String], facts: &[Fact]) -> String {
    let supported: Vec<_> = ls
        .iter()
        .filter(|l| !off(l) && !facts.contains(&Fact::Level((*l).clone())))
        .cloned()
        .collect();
    nearest_effort("low", &supported).into()
}
pub(super) fn apply(v: &mut Value, wire: Protocol, facts: &[Fact], ls: &[String]) {
    let e = sent(wire, v).to_ascii_lowercase();
    if facts.contains(&Fact::Enabled) {
        enable(v);
    } else if facts.contains(&Fact::Level(e.clone())) {
        let mut valid: Vec<String> = ls
            .iter()
            .filter(|l| !facts.contains(&Fact::Level((*l).clone())))
            .cloned()
            .collect();
        if valid.is_empty() {
            valid = ["minimal", "low", "medium", "high"]
                .into_iter()
                .map(String::from)
                .filter(|l| !facts.contains(&Fact::Level(l.clone())))
                .collect();
        }
        if !valid.is_empty() {
            set(v, wire, nearest_effort(&e, &valid));
        }
    } else if off(&e) && facts.contains(&Fact::Off) {
        set(v, wire, &on(ls, facts));
    }
}

fn required(s: &str) -> bool {
    let normalized = s
        .replace("reasoning_effort", "reasoning effort")
        .replace("can't", "cannot")
        .replace("can not", "cannot");
    let words = fields::words(&normalized);
    (0..words.len()).any(|i| match &words[i..] {
        ["reasoning", "cannot", "be", "disabled", ..]
        | ["reasoning", "cannot", "be", "turned", "off", ..] => true,
        ["reasoning", rest @ ..] => {
            let rest = rest.strip_prefix(&["effort"]).unwrap_or(rest);
            matches!(
                rest.strip_prefix(&["is"]).unwrap_or(rest),
                ["required" | "mandatory" | "missing", ..]
            )
        }
        [
            "missing" | "require" | "requires" | "need" | "needs",
            rest @ ..,
        ] => {
            let rest = match rest {
                ["a" | "the", tail @ ..] => tail,
                _ => rest,
            };
            let rest = rest.strip_prefix(&["required"]).unwrap_or(rest);
            rest.strip_prefix(&["parameter"])
                .unwrap_or(rest)
                .starts_with(&["reasoning"])
        }
        _ => false,
    })
}

pub(super) fn correct(
    v: &mut Value,
    wire: Protocol,
    msg: &str,
    sent_request: &Sent<'_>,
) -> Vec<Fact> {
    let s = msg.to_ascii_lowercase();
    let e = sent(wire, v).to_ascii_lowercase();
    let mandatory_off =
        s.contains("reasoning is mandatory for this endpoint and cannot be disabled");
    if wire == Protocol::Messages {
        if s.contains("thinking.type must be enabled")
            || s.contains("thinking.type should be enabled")
        {
            return vec![Fact::Enabled];
        }
        if v["thinking"]["type"] == "disabled" {
            if s.contains("between_tools instead of")
                || s.contains("thinking.type.between_tools") && s.contains("use")
            {
                v["thinking"] = json!({"type":"between_tools"});
                if matches!(string(&v["output_config"]["effort"]), "xhigh" | "max") {
                    v["output_config"]["effort"] = "high".into();
                }
            } else if always(&s)
                || mandatory_off
                || s.contains("thinking.type.disabled") && s.contains("is not supported")
                || levels(&s) && mentions(&s, "none")
            {
                return vec![Fact::Off];
            }
            return vec![];
        }
    }
    if gemini(&s, &e) {
        return vec![Fact::Level(e)];
    }
    if off(&e) && levels(&s) && (mentions(&s, &e) || names(&s) || s.contains("expected one of")) {
        let other = if e == "none" { "minimal" } else { "none" };
        if mentions(&s, other) {
            return vec![Fact::Level(e)];
        }
        return vec![Fact::Off];
    }
    if wire == Protocol::Chat && mandatory_off && (off(&e) || v["reasoning"].is_object()) {
        mandatory(v);
    } else if matches!(wire, Protocol::Chat | Protocol::Responses) && (off(&e) || e.is_empty()) {
        let required = required(&s);
        if off(&e) && (always(&s) || required) {
            return vec![Fact::Off];
        }
        if required {
            set(v, wire, &on(sent_request.levels, &[]));
        }
    }
    vec![]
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
    fn change(&mut self, items: &[Value], e: &str) {
        if self.current() == e {
            return;
        }
        let at = items
            .iter()
            .enumerate()
            .skip(self.n)
            .find(|(_, v)| v["role"] == "user" && matches!(string(&v["type"]), "" | "message"))
            .map_or(items.len(), |(i, _)| i);
        if self.updates.last().is_some_and(|(i, _)| *i == at) {
            self.updates.pop();
        }
        if self.current() != e {
            self.updates.push((at, e.into()));
        }
    }
    fn render(&self, old: &Value, body: &[u8]) -> Option<Vec<u8>> {
        if self.updates.is_empty() {
            return None;
        }
        let mut v = old.clone();
        let items = v["input"].as_array_mut()?;
        for (at, e) in self.updates.iter().rev() {
            let e = if e == "ultra" { "max" } else { e };
            items.insert(
                *at,
                json!({"type":"configuration_update","reasoning":{"effort":e}}),
            );
        }
        v["reasoning"]["effort"] = self.base.clone().into();
        super::learned::encode(body, old, &v)
    }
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
        let v: Value = serde_json::from_slice(body).ok()?;
        let items = v["input"].as_array()?;
        let key = digest(
            [
                ctx.conversation,
                string(&v["prompt_cache_key"]),
                r.provider,
                r.account.unwrap_or_default(),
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
            || v.get("previous_response_id").is_some()
            || v.get("context_management").is_some()
            || v["truncation"] == "auto"
            || items.iter().any(|i| i["type"] == "configuration_update")
        {
            return None;
        }
        let raw: std::collections::BTreeMap<&str, &serde_json::value::RawValue> =
            serde_json::from_slice(body).ok()?;
        let list: Vec<&serde_json::value::RawValue> =
            serde_json::from_str(raw.get("input")?.get()).ok()?;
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
        t.change(items, e);
        t.n = n;
        t.sum = sum(n);
        t.at = now;
        let result = t.render(&v, body);
        if self.0.len() == super::learned::LIMIT {
            self.0.pop_front();
        }
        self.0.push_back(t);
        result
    }
}

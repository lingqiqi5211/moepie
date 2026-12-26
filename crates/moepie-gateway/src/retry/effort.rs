//! Account capability reports and per-protocol reasoning corrections.
use super::Parsed;
use super::{Fact, Refusal, Route, Sent, fields, remove};
use moepie_core::catalog::nearest_effort;
use moepie_protocol::{Protocol, array, string};
use serde_json::{Value, json};

pub(super) const LEVELS: &[&str] = &[
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];

pub(super) fn tools(v: &mut Value, sent: &Sent<'_>, msg: &str, d: &mut super::Decision) -> bool {
    let msg = msg.to_ascii_lowercase();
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
    d.replay.once = Some(super::Once::Effort("none".into()));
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
// Code Assist and non-unified Antigravity wrap the Gemini payload. A
// top-level configuration always wins, including on unified requests.
fn gemini_thinking(v: &Value) -> &'static str {
    if v.get("generationConfig").is_none() && v["request"].get("generationConfig").is_some() {
        "/request/generationConfig/thinkingConfig"
    } else {
        "/generationConfig/thinkingConfig"
    }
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
        Protocol::Gemini => v
            .pointer(gemini_thinking(v))
            .map_or("", |tc| string(&tc["thinkingLevel"])),
    }
}
pub(super) fn set(v: &mut Value, wire: Protocol, e: &str) {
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
            let path = gemini_thinking(v);
            if let Some(tc) = v.pointer_mut(path).filter(|tc| tc.is_object()) {
                tc["thinkingLevel"] = e.into();
            }
        }
    }
}
fn names(s: &str) -> bool {
    s.replace(['.', ' ', '_', '-'], "")
        .contains("reasoningeffort")
}
fn quoted(s: &str) -> impl Iterator<Item = &str> {
    s.match_indices(['\'', '"', '`']).filter_map(|(i, q)| {
        let tail = &s[i + 1..];
        let end = tail.find(|c: char| !c.is_ascii_alphabetic())?;
        (end > 0 && tail[end..].starts_with(q)).then_some(&tail[..end])
    })
}

/// An object-level parameter permits correction, but does not name a level.
pub(super) fn targeted(err: &Parsed) -> Option<bool> {
    let mut by_level = false;
    for issue in &err.issues {
        let param = issue.target();
        if matches!(
            param.as_str(),
            "reasoning.effort"
                | "reasoning_effort"
                | "reasoning-effort"
                | "reasoning effort"
                | "reasoningeffort"
        ) {
            by_level = true;
        } else if !matches!(
            param.as_str(),
            "" | "reasoning" | "thinking" | "enable_thinking" | "output_config.effort"
        ) && !param.starts_with("thinking.")
            && !param.starts_with("thinking_")
        {
            return None;
        }
    }
    Some(by_level)
}

/// Account restrictions never authorize downgrading an explicit high effort.
pub fn account(r: Route<'_>, err: Refusal<'_>, e: &str, levels: &[String]) -> Option<Fact> {
    account_for(r, &err.parse(), e, levels)
}
pub(super) fn account_for(r: Route<'_>, err: &Parsed, e: &str, levels: &[String]) -> Option<Fact> {
    r.account?;
    if !(400..500).contains(&err.status)
        || !LEVELS.contains(&e)
        || !levels.is_empty() && !levels.iter().any(|l| l == e)
    {
        return None;
    }
    let lower = err.text.to_ascii_lowercase();
    let by_param = targeted(err)?;
    if !by_param && err.issues.iter().any(|i| !i.target().is_empty()) {
        return None;
    }
    if let Some((_, s)) = lower.split_once("unsupported value")
        && let Some((value, _)) = s.split_once(" is not supported")
    {
        let value = value.trim_start_matches(':').trim();
        if value != e && !quoted(value).any(|q| q == e && value.len() == q.len() + 2) {
            return None;
        }
    } else if !(by_param || names(&lower))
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
pub(super) fn levels(s: &str) -> bool {
    fields::words(s)
        .windows(2)
        .any(|w| matches!(w, ["low", "medium" | "high"]))
}
fn denied(s: &str) -> bool {
    ["unsupported", "invalid", "not supported", "expected one of"]
        .iter()
        .any(|w| s.contains(w))
}
fn mentions(s: &str, e: &str) -> bool {
    quoted(s).any(|q| q == e)
}
/// The stream observer supplies the status named inside the event, if any.
pub fn stream(err: Refusal<'_>, e: &str, named: Option<u16>) -> bool {
    stream_for(&err.parse(), e, named)
}
pub(super) fn stream_for(err: &Parsed, e: &str, named: Option<u16>) -> bool {
    let Some(by_param) = targeted(err) else {
        return false;
    };
    off(e)
        && matches!(err.status, 400 | 502)
        && named.is_none_or(|n| n == 400)
        && level_denial(&err.text.to_ascii_lowercase(), e, by_param)
}
fn level_denial(s: &str, e: &str, by_param: bool) -> bool {
    levels(s)
        && denied(s)
        && (by_param
            || names(s)
            || s.replace(['.', ' ', '_', '-'], "")
                .contains("thinkinglevel")
            || s.contains("thinking mode")
            || mentions(s, e))
}
pub(super) fn refuses_off(err: &Parsed) -> bool {
    let Some(by_param) = targeted(err) else {
        return false;
    };
    let s = err.text.to_ascii_lowercase();
    always(&s)
        || required(&s)
        || needs_enabled(&s)
        || gemini(&s, "none")
        || levels(&s) && (by_param || names(&s))
        || level_denial(&s, "none", by_param)
        || levels(&s)
            && ["expected one of", "invalid option: expected one of"]
                .iter()
                .any(|prefix| s.trim_start().starts_with(prefix))
}
fn always(s: &str) -> bool {
    [
        "always engages in thinking",
        "thinking cannot be disabled",
        "thinking can't be disabled",
        "thinking can not be turned off",
        "thinking cannot be turned off",
        "thinking can not be disabled",
        "thinking can't be turned off",
        "does not support disabled thinking mode",
        "thinking.type `disabled` is not supported",
        "始终思考",
        "始终开启思考",
        "始终支持思考",
        "始终启用思考",
    ]
    .iter()
    .any(|p| s.contains(p))
        || s.split("思考").skip(1).any(|tail| {
            let t = tail.split('"').next().unwrap_or_default();
            ["不可关闭", "无法关闭", "不能关闭"].iter().any(|p| {
                t.split_once(p)
                    .is_some_and(|(a, _)| a.chars().count() <= 20)
            })
        })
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
fn enable(v: &mut Value, before: Option<&[u8]>) {
    #[derive(serde::Deserialize)]
    struct Original {
        thinking: Value,
        output_config: Option<Value>,
    }
    let original = || before.and_then(|b| serde_json::from_slice::<Original>(b).ok());
    if v.get("thinking").is_none() && original().is_some()
        || v["thinking"]["type"] == "disabled"
            && original().is_some_and(|o| o.thinking["type"] == "enabled")
    {
        return;
    }
    if v["thinking"]["type"] == "adaptive" {
        if let Some(mut original) = original()
            && original.thinking["type"] == "enabled"
        {
            // Keep the current display policy, excluding the synthesized default.
            if original.thinking.get("display").is_some() {
                if let Some(display) = v["thinking"].get("display") {
                    original.thinking["display"] = display.clone();
                } else {
                    remove(&mut original.thinking, "display");
                }
            }
            v["thinking"] = original.thinking;
            if original
                .output_config
                .as_ref()
                .and_then(|c| c.get("effort"))
                .is_none()
                && let Some(c) = v.get_mut("output_config")
            {
                remove(c, "effort");
                if c.as_object().is_some_and(serde_json::Map::is_empty) {
                    remove(v, "output_config");
                }
            }
        }
        return;
    }
    if v["thinking"]["type"] == "enabled" {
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
pub(super) fn between(v: &mut Value) {
    v["thinking"] = json!({"type":"between_tools"});
    if matches!(string(&v["output_config"]["effort"]), "xhigh" | "max") {
        v["output_config"]["effort"] = "high".into();
    }
}
pub(super) fn mandatory(v: &mut Value) {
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
fn fit_enabled(v: &mut Value, request: &Sent<'_>, facts: &[Fact]) {
    if facts.contains(&Fact::Shape(super::prefill::Shape::Thinking)) {
        return;
    }
    enable(v, request.before_adaptive);
    // A protocol or earlier retry cap may already be in force. The normal
    // capper only adjusts a budget when it lowers max_tokens itself.
    if let Some(limit) = v["max_tokens"].as_u64()
        && v["thinking"]["type"] == "enabled"
        && v["thinking"]["budget_tokens"]
            .as_u64()
            .is_some_and(|n| n >= limit)
    {
        if limit > 1024 {
            v["thinking"]["budget_tokens"] = (limit - 1).into();
        } else {
            v["thinking"] = json!({"type":"disabled"});
        }
    }
}

pub(super) fn apply(v: &mut Value, wire: Protocol, facts: &[Fact], request: &Sent<'_>) {
    let ls = request.levels;
    let e = sent(wire, v).to_ascii_lowercase();
    if facts.contains(&Fact::Enabled) {
        if wire == Protocol::Messages {
            fit_enabled(v, request, facts);
        } else if off(&e) || e.is_empty() {
            set(v, wire, &on(ls, facts));
        }
    } else if off(&e) && facts.contains(&Fact::Off) {
        set(v, wire, &on(ls, facts));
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
    }
}

fn required(s: &str) -> bool {
    let normalized = s
        .replace("reasoning_effort", "reasoning effort")
        .replace("reasoningeffort", "reasoning effort")
        .replace("can't", "cannot")
        .replace("can not", "cannot");
    let words = fields::words(&normalized);
    (0..words.len()).any(|i| match &words[i..] {
        ["reasoning", "cannot", "be", "disabled", ..]
        | ["reasoning", "cannot", "be", "turned", "off", ..] => true,
        ["reasoning", "is", "required" | "mandatory", ..] => true,
        ["reasoning", "effort", rest @ ..] => {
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

pub(super) fn needs_enabled(s: &str) -> bool {
    let normalized = s
        .to_ascii_lowercase()
        .replace("thinking_type", "thinking type");
    let phrase = format!(" {} ", fields::words(&normalized).join(" "));
    ["must", "should", "has to"]
        .iter()
        .any(|w| phrase.contains(&format!(" thinking type {w} be enabled ")))
}

pub(super) fn correct(
    v: &mut Value,
    wire: Protocol,
    err: &Parsed,
    sent_request: &Sent<'_>,
    replay: &mut super::Replay,
) -> Vec<Fact> {
    let Some(by_param) = targeted(err) else {
        return vec![];
    };
    let s = err.message().to_ascii_lowercase();
    let e = sent(wire, v).to_ascii_lowercase();
    let mandatory_off =
        s.contains("reasoning is mandatory for this endpoint and cannot be disabled");
    if (wire == Protocol::Messages || sent_request.translated_turn) && needs_enabled(&s) {
        return vec![Fact::Enabled];
    }
    if wire == Protocol::Messages {
        let phrase = format!(" {} ", fields::words(&s).join(" "));
        if v["thinking"]["type"] == "disabled" {
            if phrase.contains(" between_tools instead of ")
                || phrase.contains(" use thinking type between_tools ")
            {
                replay.once = Some(super::Once::Between);
                between(v);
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
    if off(&e)
        && levels(&s)
        && (by_param || mentions(&s, &e) || names(&s) || s.contains("expected one of"))
    {
        let other = if e == "none" { "minimal" } else { "none" };
        if mentions(&s, other) {
            return vec![Fact::Level(e)];
        }
        return vec![Fact::Off];
    }
    if wire == Protocol::Chat && mandatory_off && (off(&e) || v["reasoning"].is_object()) {
        let before = v.clone();
        replay.once = Some(super::Once::Mandatory);
        mandatory(v);
        if *v != before || !off(&e) {
            return vec![];
        }
    }
    if matches!(wire, Protocol::Chat | Protocol::Responses) && (off(&e) || e.is_empty()) {
        let required = required(&s);
        if off(&e) && (always(&s) || required) {
            return vec![Fact::Off];
        }
        if required {
            let e = on(sent_request.levels, &[]);
            set(v, wire, &e);
            replay.once = Some(super::Once::Effort(e));
        }
    }
    vec![]
}

pub use super::resume::{Threads, Update};

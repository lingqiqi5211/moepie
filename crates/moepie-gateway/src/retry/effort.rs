//! Account capability reports and per-protocol reasoning corrections.
use super::{Fact, Refusal, Route, Sent, fields, remove};
use moepie_core::catalog::nearest_effort;
use moepie_protocol::{Protocol, array, string};
use serde_json::{Value, json};
use std::borrow::Cow;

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
/// Decode the actual error text, not JSON delimiters, echoed inputs or numeric codes.
pub(super) fn text(raw: &str) -> Cow<'_, str> {
    fn collect(v: &Value, depth: u8, out: &mut Vec<String>) {
        if depth == 0 {
            return;
        }
        match v {
            Value::String(s) => {
                if let Some(inner) = fields::embedded(s).filter(envelope) {
                    collect(&inner, depth - 1, out);
                } else {
                    out.push(s.clone());
                }
            }
            Value::Array(a) => a.iter().for_each(|x| collect(x, depth - 1, out)),
            Value::Object(_) => {
                for k in CARRIERS {
                    if let Some(child) = v.get(*k) {
                        collect(child, depth - 1, out);
                    }
                }
                if let Some(code) = v["code"]
                    .as_str()
                    .filter(|c| c.starts_with("invalid_encrypted_"))
                {
                    out.push(code.to_owned());
                }
                if v["type"] == "less_than_equal"
                    && let Some(k) = array(&v["loc"]).last()
                {
                    out.push(string(k).to_owned());
                }
            }
            _ => (),
        }
    }
    const CARRIERS: &[&str] = &[
        "error",
        "response",
        "message",
        "detail",
        "details",
        "description",
        "msg",
        "metadata",
        "raw",
        "errors",
    ];
    fn envelope(v: &Value) -> bool {
        v.is_array() || CARRIERS.iter().any(|k| v.get(*k).is_some()) || v.get("code").is_some()
    }
    if let Some(v) = fields::embedded(raw).filter(envelope) {
        let mut out = vec![];
        collect(&v, 12, &mut out);
        return Cow::Owned(out.join("\n"));
    }
    if raw.contains(r#"\""#) {
        return Cow::Owned(raw.replace(r#"\""#, "\""));
    }
    Cow::Borrowed(raw)
}

fn quoted(s: &str) -> impl Iterator<Item = &str> {
    s.match_indices(['\'', '"', '`']).filter_map(|(i, q)| {
        let tail = &s[i + 1..];
        let end = tail.find(|c: char| !c.is_ascii_alphabetic())?;
        (end > 0 && tail[end..].starts_with(q)).then_some(&tail[..end])
    })
}

fn parameter(raw: &str) -> String {
    let Some(v) = fields::embedded(raw) else {
        return String::new();
    };
    v["error"]["param"]
        .as_str()
        .or_else(|| v["response"]["error"]["param"].as_str())
        .or_else(|| v["param"].as_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// None rules out effort. Keep the parameter separate from the sentence so
/// that a trailing “missing” cannot become “missing reasoning effort”.
pub(super) fn targeted(raw: &str) -> Option<bool> {
    let param = parameter(raw);
    if names(&param) {
        return Some(true);
    }
    // The parent object permits a correction, but does not name a level.
    (param.is_empty()
        || param == "reasoning"
        || param.starts_with("thinking")
        || param == "output_config.effort")
        .then_some(false)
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
    let lower = text(err.message).to_ascii_lowercase();
    let param = parameter(err.message);
    if !param.is_empty() && !names(&param) {
        return None;
    }
    if let Some((_, s)) = lower.split_once("unsupported value")
        && let Some((value, _)) = s.split_once(" is not supported")
    {
        let value = value.trim_start_matches(':').trim();
        if value != e && !quoted(value).any(|q| q == e && value.len() == q.len() + 2) {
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
    let Some(by_param) = targeted(err.message) else {
        return false;
    };
    let s = text(err.message).to_ascii_lowercase();
    off(e)
        && matches!(err.status, 400 | 502)
        && named.is_none_or(|n| n == 400)
        && levels(&s)
        && denied(&s)
        && (by_param
            || names(&s)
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
fn enable(v: &mut Value) {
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

pub(super) fn correct(
    v: &mut Value,
    wire: Protocol,
    msg: &str,
    sent_request: &Sent<'_>,
    by_param: bool,
) -> Vec<Fact> {
    let s = msg.to_ascii_lowercase();
    let e = sent(wire, v).to_ascii_lowercase();
    let mandatory_off =
        s.contains("reasoning is mandatory for this endpoint and cannot be disabled");
    if wire == Protocol::Messages {
        let normalized = s.replace("thinking_type", "thinking type");
        let words = fields::words(&normalized).join(" ");
        let phrase = format!(" {words} ");
        if ["must", "should", "has to"]
            .iter()
            .any(|w| phrase.contains(&format!(" thinking type {w} be enabled ")))
        {
            return vec![Fact::Enabled];
        }
        if v["thinking"]["type"] == "disabled" {
            if phrase.contains(" between_tools instead of ")
                || phrase.contains(" use thinking type between_tools ")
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
            set(v, wire, &on(sent_request.levels, &[]));
        }
    }
    vec![]
}

pub use super::resume::{Threads, Update};

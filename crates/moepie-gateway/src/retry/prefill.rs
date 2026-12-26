//! Last-turn repair and Messages shapes. Match positions in the actual sent body.
use super::{Fact, Sent, remove};
use moepie_protocol::{Protocol, array, string};
use serde_json::{
    Value, json,
    value::{RawValue, to_raw_value},
};
use std::collections::{BTreeMap, HashSet};

pub const CONTINUE: &str = "Continue.";
pub const SUMMARY: &str =
    "Write the summary of the conversation above that the system prompt asks for.";

pub(crate) fn refused(msg: &str) -> bool {
    let s = msg.to_ascii_lowercase();
    [
        "does not support assistant message prefill",
        "does not support prefill",
        "requests ending with a model turn are not supported",
    ]
    .iter()
    .any(|p| s.contains(p))
}

fn prompt(sent: &Sent<'_>) -> &'static str {
    if sent.compact { SUMMARY } else { CONTINUE }
}

/// Reorder whole raw parts so tool results never pass through floating-point numbers.
pub(crate) fn gemini(body: &[u8], sent: &Sent<'_>) -> Option<Vec<u8>> {
    #[derive(serde::Serialize)]
    struct Turn<'a> {
        role: &'a str,
        parts: Vec<&'a RawValue>,
    }
    if sent.resuming {
        return None;
    }
    let mut fields: BTreeMap<String, &RawValue> = serde_json::from_slice(body).ok()?;
    let mut items: Vec<&RawValue> = serde_json::from_str(fields.get("contents")?.get()).ok()?;
    let last: BTreeMap<String, &RawValue> = serde_json::from_str(items.last()?.get()).ok()?;
    if serde_json::from_str::<String>(last.get("role")?.get()).ok()? != "model" {
        return None;
    }
    let parts: Vec<&RawValue> =
        serde_json::from_str::<Option<_>>(last.get("parts").map_or("[]", |v| v.get()))
            .ok()?
            .unwrap_or_default();
    let (mut before, mut results, mut after) = (vec![], vec![], vec![]);
    for raw in parts {
        let part: Value = serde_json::from_str(raw.get()).ok()?;
        if part.get("functionCall").is_some() {
            return None;
        }
        if part.get("functionResponse").is_some() {
            results.push(raw);
        } else if results.is_empty() {
            before.push(raw);
        } else {
            after.push(raw);
        }
    }
    let ask = to_raw_value(&json!({"text":prompt(sent)})).ok()?;
    if results.is_empty() {
        before.clear();
        after.push(&ask);
    } else {
        items.pop();
    }
    let mut extra = vec![];
    for (role, parts) in [("model", before), ("user", results), ("user", after)] {
        if !parts.is_empty() {
            extra.push(to_raw_value(&Turn { role, parts }).ok()?);
        }
    }
    items.extend(extra.iter().map(Box::as_ref));
    let contents = to_raw_value(&items).ok()?;
    fields.insert("contents".into(), &contents);
    serde_json::to_vec(&fields).ok()
}

pub(super) fn append(v: &mut Value, wire: Protocol, sent: &Sent<'_>) {
    if sent.resuming || wire == Protocol::Messages && !sent.translated_turn {
        return;
    }
    let ask = prompt(sent);
    let key = match wire {
        Protocol::Responses => "input",
        Protocol::Gemini => return,
        _ => "messages",
    };
    let Some(items) = v.get_mut(key).and_then(Value::as_array_mut) else {
        return;
    };
    let Some(last) = items.last() else { return };
    if last["role"] != "assistant"
        || !matches!(string(&last["type"]), "" | "message")
        || !array(&last["tool_calls"]).is_empty()
        || array(&last["content"])
            .iter()
            .any(|b| b["type"] == "tool_use")
    {
        return;
    }
    items.push(if wire == Protocol::Responses {
        json!({"type":"message","role":"user","content":[{"type":"input_text","text":ask}]})
    } else {
        json!({"role":"user","content":ask})
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    NewDisplay,
    Display,
    Thinking,
    TurnEffort,
    System,
    Safeguards,
    Deferred,
    RefsOnly,
    Refs,
}
use Shape::*;

fn beta(msg: &str) -> Vec<&str> {
    let lower = msg.to_ascii_lowercase();
    let Some((_, rest)) = lower.split_once("unexpected value") else {
        return vec![];
    };
    let start = msg.len() - rest.len();
    let Some((names, suffix)) = rest.split_once("for the `anthropic") else {
        return vec![];
    };
    if !suffix.starts_with("-beta`") && !suffix.starts_with("_beta`") {
        return vec![];
    }
    msg[start..start + names.len()]
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .collect()
}
fn known(s: &Value) -> bool {
    s == "summarized" || s == "omitted"
}
fn refs_named(msg: &str) -> bool {
    let s = msg.to_ascii_lowercase();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let near = |side: &str, terms: &[&str], left: bool| {
        terms.iter().any(|&term| {
            side.match_indices(term).any(|(at, _)| {
                let (a, b) = (&side[..at], &side[at + term.len()..]);
                !a.ends_with(word)
                    && !b.starts_with(word)
                    && (if left { b } else { a }).chars().count() <= 40
            })
        })
    };
    s.match_indices("tool_reference").any(|(i, _)| {
        let left = s[..i].rsplit(['{', '}', '\n']).next().unwrap_or_default();
        let right = s[i + 14..]
            .split(['{', '}', '\n'])
            .next()
            .unwrap_or_default();
        let both = [
            "not supported",
            "unsupported",
            "not allowed",
            "not permitted",
            "invalid",
        ];
        !left.ends_with(word)
            && !right.starts_with(word)
            && !left
                .trim_end_matches(['`', '\'', '"', '\\'])
                .strip_suffix("expected ")
                .is_some_and(|prefix| !prefix.ends_with(word))
            && (near(left, &both, true)
                || near(right, &both, false)
                || near(
                    left,
                    &[
                        "got",
                        "unknown",
                        "unexpected",
                        "does not support",
                        "doesn't support",
                        "doesnot support",
                        "cannot",
                        "can't",
                    ],
                    true,
                ))
    })
}
fn display(v: &Value, msg: &str) -> Option<Shape> {
    let d = v["thinking"].get("display");
    for name in ["thinking.adaptive.display", "thinking.enabled.display"] {
        if let Some((_, tail)) = msg.split_once(name)
            && d.is_some()
        {
            let tail = tail.trim_start_matches(':');
            if tail.starts_with(" Extra inputs are not permitted") {
                return Some(Display);
            }
            if tail.starts_with(" Input should be") && d.is_some_and(|s| !known(s)) {
                return Some(NewDisplay);
            }
        }
    }
    if v.get("thinking").is_some()
        && msg
            .split_once("Invalid input at thinking")
            .is_some_and(|(_, t)| {
                !t.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '.' | '[' | '_'))
            })
    {
        return Some(if d.is_some_and(|s| !known(s)) {
            NewDisplay
        } else {
            Thinking
        });
    }
    None
}

pub(super) fn history_error(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    [
        "messages.",
        "messages[",
        "mid-conversation reasoning effort",
        "tool_reference",
        "missing field",
        "invalid signature",
        "conversation",
        "redacted_thinking",
    ]
    .iter()
    .any(|p| lower.contains(p))
}
pub(super) fn refused_shapes(v: &Value, msg: &str, headers: &[String]) -> Vec<Fact> {
    let mut facts = vec![];
    for name in beta(msg) {
        if headers.iter().any(|s| s == name)
            || array(&v["anthropic_beta"]).iter().any(|s| s == name)
        {
            facts.push(Fact::Beta(name.into()));
        }
    }
    let mut add = |shape| facts.push(Fact::Shape(shape));
    if let Some(d) = display(v, msg) {
        add(d);
    }
    if msg
        .replace(": Extra", " Extra")
        .contains("safeguards Extra inputs are not permitted")
        && v.get("safeguards").is_some()
    {
        add(Safeguards);
    }
    let ms = array(&v["messages"]);
    let path = |suffix: &str| {
        msg.split("messages.")
            .skip(1)
            .filter_map(move |p| {
                let (i, t) = p.split_once('.')?;
                t.starts_with(suffix)
                    .then(|| i.parse::<usize>().ok())
                    .flatten()
            })
            .collect::<Vec<_>>()
    };
    if path("role")
        .iter()
        .any(|&i| ms.get(i).is_some_and(|m| m["role"] == "system"))
    {
        add(System);
    }
    if (msg.contains("Mid-conversation reasoning effort (configuration_update) is not supported")
        || !path("output_config: Extra inputs are not permitted").is_empty()
        || !path("output_config Extra inputs are not permitted").is_empty())
        && ms.iter().any(|m| m.get("output_config").is_some())
    {
        add(TurnEffort);
    }
    let blocks = || ms.iter().flat_map(|m| array(&m["content"]));
    let deferred = msg.contains("messages[")
        && [
            "tool_addition",
            "tool_removal",
            "tool_definition",
            "tool_reference",
        ]
        .iter()
        .any(|n| msg.contains(&format!("].content: unknown variant `{n}`")))
        && blocks().any(deferred_block);
    if deferred {
        add(Deferred);
    }
    let results = || {
        blocks()
            .filter(|b| b["type"] == "tool_result")
            .map(|b| array(&b["content"]))
    };
    if msg.contains("missing field `content`") && results().any(only_refs) {
        add(RefsOnly);
    }
    if !deferred && refs_named(msg) && results().flatten().any(reference) {
        add(Refs);
    }
    facts
}
fn reference(b: &Value) -> bool {
    b["type"] == "tool_reference"
}
fn only_refs(bs: &[Value]) -> bool {
    !bs.is_empty() && bs.iter().all(reference)
}
fn deferred_block(b: &Value) -> bool {
    matches!(
        string(&b["type"]),
        "tool_addition" | "tool_removal" | "tool_reference"
    )
}
fn loaded(b: &Value) -> String {
    format!(
        "Tool {} is loaded and can be called now.",
        string(&b["tool_name"])
    )
}
fn text(s: &str) -> Value {
    json!({"type":"text","text":s})
}
fn fix_refs(b: &mut Value, facts: &[Fact], named: &mut HashSet<String>) {
    if b["type"] != "tool_result" {
        return;
    }
    let Some(parts) = b.get_mut("content").and_then(Value::as_array_mut) else {
        return;
    };
    if facts.contains(&Fact::Shape(Refs)) {
        parts.retain_mut(|p| {
            if !reference(p) {
                return true;
            }
            let name = string(&p["tool_name"]);
            if name.is_empty() {
                return false;
            }
            named.insert(name.into());
            *p = text(&loaded(p));
            true
        });
    } else if facts.contains(&Fact::Shape(RefsOnly)) && only_refs(parts) {
        parts.insert(
            0,
            text(&parts.iter().map(loaded).collect::<Vec<_>>().join("\n")),
        );
    }
}
fn empty(v: &Value) -> bool {
    v.is_null()
        || v == ""
        || v.as_array().is_some_and(|a| {
            a.iter()
                .all(|b| b["type"] == "text" && string(&b["text"]).is_empty())
        })
}
fn move_system(m: &Value, moved: &mut Vec<Value>) {
    if let Some(s) = m["content"].as_str().filter(|s| !s.is_empty()) {
        moved.push(text(s));
    }
    moved.extend(
        array(&m["content"])
            .iter()
            .filter(|b| b["type"] == "text" && !string(&b["text"]).is_empty())
            .cloned(),
    );
}
fn history(v: &mut Value, facts: &[Fact]) {
    let mut moved = vec![];
    let mut named = HashSet::new();
    let mut tools = array(&v["tools"]).to_vec();
    let mut have: HashSet<_> = tools
        .iter()
        .map(|t| string(&t["name"]).to_owned())
        .collect();
    let Some(ms) = v.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    ms.retain_mut(|m| {
        if facts.contains(&Fact::Shape(System)) && m["role"] == "system" {
            move_system(m, &mut moved);
            return false;
        }
        if facts.contains(&Fact::Shape(TurnEffort))
            && remove(m, "output_config")
            && m["role"] == "system"
            && empty(&m["content"])
        {
            return false;
        }
        let Some(bs) = m.get_mut("content").and_then(Value::as_array_mut) else {
            return true;
        };
        let was_empty = bs.is_empty();
        bs.retain_mut(|b| {
            if facts.contains(&Fact::Shape(Deferred)) && deferred_block(b) {
                let def = &b["tool"]["definition"];
                let name = string(&def["name"]);
                if b["type"] == "tool_addition"
                    && b["tool"]["type"] == "tool_definition"
                    && !name.is_empty()
                    && have.insert(name.into())
                {
                    tools.push(def.clone());
                }
                return false;
            }
            fix_refs(b, facts, &mut named);
            true
        });
        was_empty || !bs.is_empty()
    });
    if !moved.is_empty() {
        let mut top = array(&v["system"]).to_vec();
        if let Some(s) = v["system"].as_str().filter(|s| !s.is_empty()) {
            top.push(text(s));
        }
        top.extend(moved);
        v["system"] = Value::Array(top);
    }
    for tool in &mut tools {
        if named.contains(string(&tool["name"])) {
            remove(tool, "defer_loading");
        }
    }
    if !tools.is_empty() {
        v["tools"] = Value::Array(tools);
    }
}

pub(super) fn shapes(v: &mut Value, facts: &[Fact]) {
    if let Some(bs) = v.get_mut("anthropic_beta").and_then(Value::as_array_mut) {
        let n = bs.len();
        bs.retain(|b| !facts.iter().any(|f| matches!(f,Fact::Beta(s) if b==s)));
        if n > 0 && bs.is_empty() {
            remove(v, "anthropic_beta");
        }
    }
    let has = |shape| facts.contains(&Fact::Shape(shape));
    if has(Safeguards) {
        remove(v, "safeguards");
    }
    if has(Thinking) {
        remove(v, "thinking");
    }
    if let Some(th) = v.get_mut("thinking") {
        if has(Display) {
            remove(th, "display");
        } else if has(NewDisplay) && !known(&th["display"]) {
            if th["display"] == "highlights" {
                th["display"] = "summarized".into();
            } else {
                remove(th, "display");
            }
        }
    }
    if [System, TurnEffort, Deferred, Refs, RefsOnly]
        .into_iter()
        .any(has)
    {
        history(v, facts);
    }
}

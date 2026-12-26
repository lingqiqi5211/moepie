//! Recognize only a rejection of the field itself, at the level where we sent it.
use super::{Fact, Parsed, refusal::Issue, remove};
use moepie_protocol::{
    Protocol, array,
    ir::{Choice, Request},
    string,
};
use serde_json::Value;

/// Owned by one candidate. Decode the unchanged input again when changing
/// routes. Never lend a shared IR to a retry that edits tools or signatures.
pub struct RouteRequest(pub Request);

/// Replay Forced on a translated request, before the destination codec runs.
pub fn unforce(RouteRequest(req): &mut RouteRequest) -> bool {
    match &req.choice {
        Some(Choice::Required) => (),
        Some(Choice::Named(name)) => req.tools.retain(|tool| tool.name == *name),
        _ => return false,
    }
    req.choice = Some(Choice::Auto);
    true
}
pub(super) fn words(s: &str) -> Vec<&str> {
    s.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|s| !s.is_empty())
        .collect()
}

impl super::Budget {
    pub fn unforce(&mut self, req: &mut RouteRequest, err: super::Refusal<'_>) -> Option<Fact> {
        self.unforce_parsed(req, &err.parse())
    }
    pub fn unforce_parsed(&mut self, req: &mut RouteRequest, err: &Parsed) -> Option<Fact> {
        let words = words(err.message()).join(" ").to_ascii_lowercase();
        let reason = "custom for object type additionalproperties must be explicitly set to false";
        let custom = words.match_indices("tools ").any(|(at, _)| {
            words[at + 6..]
                .split_once(' ')
                .is_some_and(|(i, s)| i.parse::<usize>().is_ok() && s.starts_with(reason))
        });
        if self.tries >= super::MAX_RETRIES
            || err.status != 400
            || !(custom || words.contains("tool_choice type tool and any are not supported"))
            || !unforce(req)
        {
            return None;
        }
        self.tries += 1;
        Some(Fact::Forced)
    }
}

const OPTIONAL: &[&str] = &[
    "store",
    "metadata",
    "service_tier",
    "prompt_cache_key",
    "prompt_cache_retention",
    "prompt_cache_options",
    "safety_identifier",
    "stream_options",
    "parallel_tool_calls",
    "verbosity",
    "thinking",
    "enable_thinking",
];
const SAMPLING: &[&str] = &["temperature", "top_p"];
const THOUGHT: &[&str] = &["reasoning_details", "reasoning_content", "reasoning"];
const PASS: &str = "internal_chat_message_metadata_passthrough";
const QUOTES: [char; 3] = ['\'', '"', '`'];
fn starts_word(s: &str, word: &str) -> bool {
    s.strip_prefix(word)
        .is_some_and(|t| !t.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
}
fn denial(s: &str) -> bool {
    let s = s.trim_start();
    let s = s.strip_prefix("is ").unwrap_or(s).trim_start();
    starts_word(s, "unsupported") || starts_word(s, "not supported")
}
fn named(text: &str, key: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    for (i, _) in text.match_indices(key) {
        let left = &lower[..i];
        let right = &lower[i + key.len()..];
        let quoted = left.ends_with(QUOTES) && right.starts_with(QUOTES);
        let (prefix, tail) = if quoted {
            (&left[..left.len() - 1], &right[1..])
        } else {
            (left, right)
        };
        if !quoted
            && prefix.trim().is_empty()
            && tail.trim_start().starts_with("is ")
            && denial(tail)
        {
            return true;
        }
        if quoted
            && tail.trim_start().starts_with("at ")
            && !tail.trim_start().starts_with("at '':")
            && !tail.trim_start().starts_with("at \"\":")
        {
            continue;
        }
        let p = prefix.trim_end();
        let label = p.strip_suffix(':').unwrap_or(p);
        if [
            "unsupported parameter",
            "unsupported field",
            "unsupported property",
            "unsupported argument",
        ]
        .iter()
        .any(|w| suffix(label, w))
            && (quoted
                || p.ends_with(':')
                    && !tail.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
        {
            return true;
        }
        if !quoted {
            continue;
        }
        if [
            "unknown name",
            "unknown field",
            "unknown parameter",
            "unrecognized argument",
            "unrecognized parameter",
            "unrecognized request argument",
            "unrecognized request parameter",
            "unrecognized request argument supplied",
            "unrecognized request parameter supplied",
        ]
        .iter()
        .any(|w| suffix(label, w))
        {
            return true;
        }
        if (prefix.is_empty()
            || ["parameter", "field", "property", "argument"]
                .iter()
                .any(|w| suffix(p, w)))
            && denial(tail)
        {
            return true;
        }
        if key == "service_tier"
            && [" is unsupported for", " is not supported for"]
                .iter()
                .any(|w| p.strip_suffix(w).is_some_and(|v| v.ends_with(QUOTES)))
        {
            return true;
        }
    }
    false
}
fn suffix(text: &str, word: &str) -> bool {
    text.strip_suffix(word)
        .is_some_and(|s| !s.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
}

fn unsupported(i: &Issue, key: &str) -> bool {
    if i.invalid {
        return false;
    }
    if !i.loc.is_empty() || i.extra {
        return i.extra && matches!(i.loc.as_slice(),[k] if k==key);
    }
    i.unsupported && i.param == key || (i.param.is_empty() || i.param == key) && named(&i.text, key)
}
fn walk(err: &Parsed, test: impl Fn(&Issue) -> bool) -> bool {
    err.issues
        .iter()
        .any(|i| !i.invalid && (i.loc.is_empty() || i.extra) && test(i))
}
fn message(err: &Parsed, key: &str) -> bool {
    let needle = format!("the {key} at position ");
    walk(err, |i| {
        matches!(i.loc.as_slice(),[head,..,last] if head=="messages" && last==key)
            || i.text
                .split_once(&needle)
                .is_some_and(|(_, s)| s.starts_with(|c: char| c.is_ascii_digit()))
    })
}

fn strict(v: &Issue) -> bool {
    if matches!(v.loc.as_slice(),[t,i,k] if t=="tools" && i.is_u64() && k=="strict")
        || matches!(v.loc.as_slice(),[t,i,f,k] if t=="tools" && i.is_u64() && f=="function" && k=="strict")
    {
        return true;
    }
    let s = v.text.to_ascii_lowercase();
    for (at, _) in s.match_indices("tools") {
        let path = &s[at + 5..];
        let Some(p) = path.strip_prefix(['[', '.']) else {
            continue;
        };
        let end = p.trim_start_matches(|c: char| c.is_ascii_digit());
        if p.len() == end.len() {
            continue;
        }
        let Some(tail) = end.trim_start_matches(']').strip_prefix('.') else {
            continue;
        };
        let name = tail
            .split_once('.')
            .filter(|(part, _)| !part.contains(char::is_whitespace) && !part.starts_with("strict"))
            .map_or(tail, |(_, s)| s);
        if !starts_word(name, "strict") {
            continue;
        }
        let before = s[..at].rsplit(['\n', '{', '}']).next().unwrap_or_default();
        let after = name[6..].split(['\n', '{', '}']).next().unwrap_or_default();
        if [
            "unsupported",
            "unknown",
            "unrecognized",
            "not supported",
            "not allowed",
            "not permitted",
            "forbidden",
            "extra input",
            "extra field",
            "extra parameter",
        ]
        .iter()
        .any(|w| {
            before
                .rfind(w)
                .is_some_and(|i| before.len() - i - w.len() <= 120)
                || after.find(w).is_some_and(|i| i <= 41)
        }) {
            return true;
        }
    }
    false
}

fn passthrough(s: &str) -> Option<String> {
    for (at, _) in s.match_indices("input[") {
        let Some((index, path)) = s[at + 6..].split_once("].") else {
            continue;
        };
        let Some(rest) = path.strip_prefix(PASS) else {
            continue;
        };
        if index.parse::<usize>().is_err() {
            continue;
        }
        let field = rest.strip_prefix('.').map(|s| {
            s.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap_or_default()
        });
        let tail = &rest[field.map_or(0, |f| 1 + f.len())..];
        if tail
            .trim_start_matches(']')
            .trim_start()
            .starts_with("[unknown_parameter]")
            || tail.starts_with('\'')
                && s[..at]
                    .to_ascii_lowercase()
                    .trim_end_matches('\'')
                    .trim_end()
                    .trim_end_matches(':')
                    .ends_with("unknown parameter")
        {
            return Some(field.unwrap_or_default().into());
        }
    }
    None
}

pub(super) fn token(s: &str) -> Option<&'static str> {
    let lower = s.to_ascii_lowercase();
    for (i, _) in lower.match_indices("use ") {
        if !suffix(&lower[..i + 3], "use") {
            continue;
        }
        let next = lower[i + 4..].trim_start().trim_start_matches(QUOTES);
        for k in ["max_tokens", "max_completion_tokens"] {
            if starts_word(next, k) {
                return Some(k);
            }
        }
    }
    None
}

pub(super) fn history(wire: Protocol, err: &Parsed) -> bool {
    match wire {
        Protocol::Chat => THOUGHT.iter().any(|k| message(err, k)),
        Protocol::Responses => passthrough(&err.text).is_some(),
        _ => false,
    }
}
pub(super) fn refused(wire: Protocol, body: &Value, err: &Parsed) -> Vec<Fact> {
    let mut facts = Vec::new();
    for &k in OPTIONAL.iter().chain(SAMPLING) {
        if body.get(k).is_some() && err.issues.iter().any(|i| unsupported(i, k)) {
            facts.push(if SAMPLING.contains(&k) {
                Fact::Sampling(k)
            } else {
                Fact::Optional(k)
            });
        }
    }
    if wire == Protocol::Chat {
        for &k in THOUGHT {
            if array(&body["messages"]).iter().any(|m| m.get(k).is_some()) && message(err, k) {
                facts.push(Fact::Message(k));
            }
        }
    }
    if wire == Protocol::Responses
        && let Some(k) = passthrough(&err.text)
        && array(&body["input"]).iter().any(|m| {
            m.get(PASS)
                .is_some_and(|p| k.is_empty() || p.get(&k).is_some())
        })
    {
        facts.push(Fact::Passthrough(k));
    }
    if matches!(wire, Protocol::Chat | Protocol::Responses)
        && walk(err, strict)
        && let Some(mut tools) = body.get("tools").cloned()
        && strip(&mut tools, wire)
    {
        facts.push(Fact::Strict);
    }
    facts
}
pub(super) fn opposite(k: &str) -> &'static str {
    if k == "max_tokens" {
        "max_completion_tokens"
    } else {
        "max_tokens"
    }
}
fn strip(tools: &mut Value, wire: Protocol) -> bool {
    let mut changed = false;
    for t in tools.as_array_mut().into_iter().flatten() {
        if wire == Protocol::Responses && t["type"] == "namespace" {
            if let Some(inner) = t.get_mut("tools") {
                changed |= strip(inner, wire);
            }
        } else if wire == Protocol::Chat {
            if let Some(f) = t.get_mut("function") {
                changed |= remove(f, "strict");
            }
        } else {
            changed |= remove(t, "strict");
        }
    }
    changed
}
fn drop_message(m: &mut Value, k: &str, facts: &[Fact]) {
    if k == "reasoning_details"
        && m.get(k).is_some()
        && string(&m["reasoning_content"]).is_empty()
        && !facts.contains(&Fact::Message("reasoning_content"))
    {
        let mut text = string(&m["reasoning"]).to_owned();
        if text.is_empty() {
            for item in array(&m[k]) {
                text.push_str(
                    item["text"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| string(&item["summary"])),
                );
            }
        }
        if !text.is_empty() {
            remove(m, "reasoning");
            m["reasoning_content"] = text.into();
        }
    }
    remove(m, k);
}

pub(super) fn apply(v: &mut Value, wire: Protocol, facts: &[Fact]) {
    for f in facts {
        match f {
            Fact::Optional(k) | Fact::Sampling(k) => {
                remove(v, k);
            }
            Fact::Message(k) => {
                for m in v
                    .get_mut("messages")
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    drop_message(m, k, facts);
                }
            }
            Fact::Token(to) => {
                if let Some(m) = v.as_object_mut()
                    && let Some(n) = m.remove(opposite(to))
                {
                    m.entry(*to).or_insert(n);
                }
            }
            Fact::Strict => {
                if let Some(tools) = v.get_mut("tools") {
                    strip(tools, wire);
                }
            }
            Fact::Passthrough(k) => {
                for m in v
                    .get_mut("input")
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    if k.is_empty() {
                        remove(m, PASS);
                    } else if let Some(p) = m.get_mut(PASS) {
                        remove(p, k);
                    }
                }
            }
            _ => (),
        }
    }
}

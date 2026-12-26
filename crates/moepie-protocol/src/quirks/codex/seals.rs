//! Keep sealed tasks on a backend that can open them. Never inspect tool arguments.
use super::{
    Account, Action, List, Object, Target, Vendor, edit, edit_wire, get, kind, null, put, text,
};
use crate::{Protocol, messages::Fields, reply::repair::names::sealed};
use serde::{
    Deserializer,
    de::{MapAccess, Visitor},
};
use serde_json::{
    json,
    value::{RawValue, to_raw_value},
};
use std::fmt;

const METADATA: &str = "internal_chat_message_metadata_passthrough";

/// Evidence for a key relay comes from gateway affinity or the usage log.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Reader {
    /// The target answered the lead/conversation and can use Responses for this model.
    SameResponsesRelay,
    /// Some other candidate can read the payload. Skip this candidate.
    AnotherCandidate,
    #[default]
    Unavailable,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Access {
    #[default]
    Ordinary,
    Remote,
    /// Caller verified both CodexAsSent and the Codex client headers.
    CodexAsSent,
}

#[derive(Clone, Copy, Default)]
pub struct VendorOptions {
    pub reader: Reader,
    pub access: Access,
    pub compaction: bool,
    pub bare_refused: bool,
    pub text_refused: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AgentError {
    NeedsOtherReader,
    SealedTask,
}

// Inspect every spelling for seals so
// an unrelated alias cannot hide a task from the reader check.
fn aliases<'a>(m: &'a Object, key: &'static str) -> impl Iterator<Item = &'a str> {
    m.keys()
        .filter(move |k| k.eq_ignore_ascii_case(key))
        .map(String::as_str)
}

// Go's struct decoder reads the last spelling. Only conflicting names need
// offsets from the original item, since Object sorts its keys.
fn field_name<'a>(m: &'a Object, raw: &RawValue, key: &'static str) -> &'a str {
    let mut names = aliases(m, key);
    let first = names.next().unwrap_or(key);
    if names.next().is_none() {
        return first;
    }
    let fields: Fields = serde_json::from_str(raw.get()).expect("parsed item");
    aliases(m, key)
        .max_by_key(|name| crate::chat::span(raw.get().as_bytes(), fields[*name]).start)
        .unwrap_or(first)
}

fn encrypted(part: &Object) -> bool {
    aliases(part, "type").any(|k| text(part, k) == "encrypted_content")
        && aliases(part, "encrypted_content").any(|k| sealed(&text(part, k)))
}
fn agent_parts(item: &Object) -> Option<List> {
    if !aliases(item, "type").any(|k| text(item, k) == "agent_message") {
        return None;
    }
    aliases(item, "content")
        .filter_map(|k| get::<List>(item, k))
        .find(|parts| parts.iter().any(|p| sealed_part(p)))
}

pub fn has_sealed_agent(body: &[u8]) -> bool {
    if memchr::memmem::find(body, b"agent_message").is_none()
        && memchr::memmem::find(body, br"\u").is_none()
    {
        return false;
    }
    let Some(input) = serde_json::from_slice::<Fields>(body)
        .ok()
        .and_then(|m| m.get("input").copied())
    else {
        return false;
    };
    serde_json::from_str::<Vec<&RawValue>>(input.get()).is_ok_and(|a| {
        a.into_iter().any(|raw| {
            (raw.get().contains("agent_message") || raw.get().contains(r"\u"))
                && serde_json::from_str::<Object>(raw.get())
                    .is_ok_and(|m| agent_parts(&m).is_some())
        })
    })
}

// Only a plain MESSAGE header permits substitution. Unknown headers may carry
// the entire task. A client can still recover the final reply as plain text.
fn ordinary_message(item: &Object, parts: &List) -> bool {
    let message = parts.iter().any(|part| {
        serde_json::from_str::<Object>(part.get()).is_ok_and(|m| {
            kind(&m) == "input_text" && text(&m, "text").starts_with("Message Type: MESSAGE\n")
        })
    });
    message
        && kind(item) == "agent_message"
        && item.contains_key("content")
        && aliases(item, "content").count() == 1
        && aliases(item, "type").count() == 1
}

pub(super) fn sealed_transcript(item: &Object) -> Option<String> {
    let parts = agent_parts(item)?;
    let notice = if ordinary_message(item, &parts) {
        "[An encrypted agent message could not be included.]"
    } else {
        "[Encrypted agent task content could not be included.]"
    };
    let visible = parts
        .iter()
        .filter_map(|raw| serde_json::from_str::<Object>(raw.get()).ok())
        .filter(|part| !encrypted(part))
        .map(|part| text(&part, "text"))
        .filter(|s| !s.is_empty());
    Some(
        visible
            .chain(std::iter::once(notice.to_owned()))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

fn notice(item: &Object, parts: &List) -> Result<Box<RawValue>, AgentError> {
    if !ordinary_message(item, parts) {
        return Err(AgentError::SealedTask);
    }
    let from = get::<String>(item, "author")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "another agent".into());
    let note = format!(
        "[This message from {from} was sealed by the ChatGPT backend. This model cannot open it. The agent's final result still reaches the agent that spawned it as text.]"
    );
    Ok(to_raw_value(&json!({"type":"input_text","text":note})).unwrap())
}

fn sealed_part(part: &RawValue) -> bool {
    serde_json::from_str::<Object>(part.get()).is_ok_and(|m| encrypted(&m))
}

fn substitute(item: &mut Object, mut parts: List) -> Result<Action, AgentError> {
    let replacement = notice(item, &parts)?;
    for part in &mut parts {
        if sealed_part(part) {
            *part = replacement.clone();
        }
    }
    put(item, "content", parts);
    Ok(Action::Update)
}

/// Before vendor selection, replace only sealed MESSAGE fragments. Copy every
/// other byte from the request, including the original reasoning history.
pub fn without_sealed_messages(body: Vec<u8>) -> Result<Vec<u8>, AgentError> {
    let Some(items) = serde_json::from_slice::<Fields>(&body)
        .ok()
        .and_then(|root| serde_json::from_str::<Vec<&RawValue>>(root.get("input")?.get()).ok())
    else {
        return Ok(body);
    };
    let mut out = Vec::new();
    let mut at = 0;
    for raw in items {
        let Ok(item) = serde_json::from_str::<Object>(raw.get()) else {
            continue;
        };
        let Some(parts) = agent_parts(&item) else {
            continue;
        };
        let replacement = notice(&item, &parts)?;
        let fields: Fields = serde_json::from_str(raw.get()).expect("parsed item");
        let original: Vec<&RawValue> =
            serde_json::from_str(fields["content"].get()).expect("parsed parts");
        for part in original.into_iter().filter(|p| sealed_part(p)) {
            let span = crate::chat::span(&body, part);
            out.extend_from_slice(&body[at..span.start]);
            out.extend_from_slice(replacement.get().as_bytes());
            at = span.end;
        }
    }
    if at == 0 {
        return Ok(body);
    }
    out.extend_from_slice(&body[at..]);
    Ok(out)
}

impl Target<'_> {
    pub fn reads_agent(self, reader: Reader) -> bool {
        self.account == Account::Codex
            || self.account == Account::None && reader == Reader::SameResponsesRelay
    }

    /// Run before translation. Check all candidates before allowing the
    /// ordinary-message fallback. A task failure has no sendable body.
    pub fn for_vendor(self, body: Vec<u8>, options: VendorOptions) -> Result<Vec<u8>, AgentError> {
        let private = self.openai();
        let check = !self.reads_agent(options.reader) && has_sealed_agent(&body);
        if check && options.reader == Reader::AnotherCandidate {
            return Err(AgentError::NeedsOtherReader);
        }
        let body = self.filter_programs(body, options.access);
        let mut error = None;
        let body = edit(body, |root| {
            let mut changed = !private && strip_top(root);
            let mut effort = String::new();
            let policy = self.reasoning(root, options);
            changed |= edit_wire(root, |_, item, raw| {
                if check && let Some(parts) = agent_parts(item) {
                    match substitute(item, parts) {
                        Ok(_) => {
                            if !private {
                                strip_item(item);
                            }
                            return Action::Update;
                        }
                        Err(e) => {
                            error = Some(e);
                            return Action::Keep;
                        }
                    }
                }
                let typ = kind(item);
                let mut updated = !private && strip_item(item);
                if policy.omit(item, raw) {
                    return Action::Drop;
                }
                if private {
                    return Action::Keep;
                }
                if typ == "configuration_update" {
                    if let Some(r) = get::<Object>(item, "reasoning")
                        && let Some(e) = get::<String>(&r, "effort").filter(|s| !s.is_empty())
                    {
                        effort = e;
                    }
                    return Action::Drop;
                }
                if options.compaction
                    && (null(item, "type") || typ == "message")
                    && text(item, "role") == "developer"
                {
                    put(item, "role", "system");
                    updated = true;
                }
                if updated {
                    Action::Update
                } else {
                    Action::Keep
                }
            });
            if !effort.is_empty()
                && let Some(mut r) = get::<Object>(root, "reasoning")
            {
                put(&mut r, "effort", effort);
                put(root, "reasoning", r);
            }
            changed
        });
        error.map_or(Ok(body), Err)
    }

    pub(in crate::quirks) fn filter_programs(self, body: Vec<u8>, access: Access) -> Vec<u8> {
        if self.openai()
            || access == Access::Remote
            || access == Access::CodexAsSent && self.account == Account::None
        {
            body
        } else {
            without_programs(body)
        }
    }

    fn reasoning(self, root: &Object, o: VendorOptions) -> Reasoning {
        let strict = matches!(self.rules.vendor, Vendor::OpenAi | Vendor::Azure);
        let replay = self.rules.replay(Protocol::Responses);
        Reasoning {
            bare: !replay && (strict || o.bare_refused) && get::<bool>(root, "store") != Some(true),
            text: !replay && (strict || self.account == Account::Codex || o.text_refused),
        }
    }

    pub(in crate::quirks) fn filter_reasoning(self, body: Vec<u8>) -> Vec<u8> {
        if memchr::memmem::find(&body, b"reasoning").is_none()
            && memchr::memmem::find(&body, br"\u").is_none()
        {
            return body;
        }
        edit(body, |root| {
            let policy = self.reasoning(root, VendorOptions::default());
            (policy.bare || policy.text)
                && edit_wire(root, |_, item, raw| {
                    if policy.omit(item, raw) {
                        Action::Drop
                    } else {
                        Action::Keep
                    }
                })
        })
    }
}

struct Reasoning {
    bare: bool,
    text: bool,
}

impl Reasoning {
    fn omit(&self, item: &Object, raw: &RawValue) -> bool {
        if text(item, field_name(item, raw, "type")) != "reasoning" || agent_parts(item).is_some() {
            return false;
        }
        let enc = field_name(item, raw, "encrypted_content");
        self.bare && (null(item, enc) || get::<String>(item, enc).is_some_and(|v| v.is_empty()))
            || self.text
                && get::<List>(item, field_name(item, raw, "content"))
                    .is_some_and(|v| !v.is_empty())
    }
}

fn strip_item(item: &mut Object) -> bool {
    let mut changed = item.remove(METADATA).is_some();
    changed |= item.remove("encrypted_function_args").is_some();
    if !matches!(
        kind(item).as_str(),
        "reasoning" | "compaction" | "compaction_summary" | "context_compaction"
    ) {
        changed |= item.remove("encrypted_content").is_some();
    }
    changed
}
fn strip_top(root: &mut Object) -> bool {
    let mut changed = false;
    if let Some(mut stream) = get::<Object>(root, "stream_options")
        && stream.remove("reasoning_summary_delivery").is_some()
    {
        if stream.is_empty() {
            root.remove("stream_options");
        } else {
            put(root, "stream_options", stream);
        }
        changed = true;
    }
    if let Some(mut inc) = get::<Vec<String>>(root, "include")
        && inc.iter().any(|s| s == "output.encrypted_content")
    {
        inc.retain(|s| s != "output.encrypted_content");
        if inc.is_empty() {
            root.remove("include");
        } else {
            put(root, "include", inc);
        }
        changed = true;
    }
    changed
}

/// Supplied by the refusal classifier. A named item takes precedence over
/// the wider foreign-reasoning fallback, even for an encrypted-content error.
pub enum Refusal<'a> {
    Passthrough(&'a str),
    NotFound(&'a str),
    ForeignReasoning(Option<&'a str>),
}

pub fn without_unreadable(
    body: &[u8],
    refusal: Refusal<'_>,
) -> Result<Option<Vec<u8>>, AgentError> {
    let mut root = match serde_json::from_slice::<Object>(body) {
        Ok(m) => m,
        Err(_) => return Ok(None),
    };
    let mut blocked = false;
    let mut changed = edit_wire(&mut root, |_, item, raw| {
        let id = match refusal {
            Refusal::Passthrough(field) => return remove_metadata(item, field),
            Refusal::NotFound(id) | Refusal::ForeignReasoning(Some(id)) => id,
            Refusal::ForeignReasoning(None) => return Action::Keep,
        };
        if !id.is_empty() && text(item, field_name(item, raw, "id")) == id {
            if let Some(parts) = agent_parts(item) {
                if let Ok(action) = substitute(item, parts) {
                    // Retrying with the refused handle would fail again.
                    item.retain(|key, _| !key.eq_ignore_ascii_case("id"));
                    return action;
                }
                blocked = true;
            }
            return Action::Drop;
        }
        Action::Keep
    });
    if blocked {
        return Err(AgentError::SealedTask);
    }
    if !changed && matches!(refusal, Refusal::ForeignReasoning(_)) {
        changed = edit_wire(&mut root, |_, item, raw| {
            if text(item, field_name(item, raw, "type")) == "reasoning"
                && agent_parts(item).is_none()
            {
                Action::Drop
            } else {
                Action::Keep
            }
        });
    }
    Ok(changed.then(|| serde_json::to_vec(&root).unwrap()))
}
fn remove_metadata(item: &mut Object, field: &str) -> Action {
    if field.is_empty() {
        return if item.remove(METADATA).is_some() {
            Action::Update
        } else {
            Action::Keep
        };
    }
    if let Some(mut meta) = get::<Object>(item, METADATA)
        && meta.remove(field).is_some()
    {
        put(item, METADATA, meta);
        return Action::Update;
    }
    Action::Keep
}

// A request can contain the same top-level key more than once. Preserve
// whitespace and every other byte when this is the only edit.
fn without_programs(body: Vec<u8>) -> Vec<u8> {
    if memchr::memmem::find(&body, b"access_programs").is_none()
        && memchr::memmem::find(&body, br"\u").is_none()
    {
        return body;
    }
    let mut de = serde_json::Deserializer::from_slice(&body);
    if let Ok(Some(out)) = (&mut de).deserialize_map(Programs(&body))
        && de.end().is_ok()
    {
        return out;
    }
    body
}
struct Programs<'a>(&'a [u8]);
impl<'de> Visitor<'de> for Programs<'de> {
    type Value = Option<Vec<u8>>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a request object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let body = self.0;
        let start = body.iter().position(|&b| b == b'{').unwrap() + 1;
        let mut at = start;
        let mut out = Vec::new();
        let mut changed = false;
        while let Some((key, value)) = map.next_entry::<String, &RawValue>()? {
            let end = crate::chat::span(body, value).end;
            if key == "access_programs" {
                changed = true;
            } else {
                let mut part = &body[at..end];
                if out.is_empty() && at > start {
                    // Remove the leading field's separator, including its trailing space.
                    part = part[part.iter().position(|&b| b == b',').unwrap() + 1..]
                        .trim_ascii_start();
                }
                out.extend_from_slice(part);
            }
            at = end;
        }
        Ok(changed.then(|| [&body[..start], &out, &body[at..]].concat()))
    }
}

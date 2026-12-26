//! Identify conversations before translation. Only digests enter routing state.
use crate::plan::{Candidate, Credential};
use axum::http::HeaderMap;
use moepie_protocol::ir::{Content, Request, Role};
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use sha2::{Digest, Sha256};
use std::{borrow::Cow, collections::HashMap};

const NATIVE: &[&str] = &[
    "x-opencode-session",
    "x-session-affinity",
    "x-session-id",
    "session_id",
    "session-id",
    "x-claude-code-session-id",
    "x-conversation-id",
    "x-deepseek-harness-session-id",
];
const META: &str = "x-codex-turn-metadata";
const PARENT: &str = "x-codex-parent-thread-id";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    pub number: usize,
    pub within: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionKey {
    pub(crate) scope: [u8; 32],
    pub(crate) conversation: [u8; 32],
    pub(crate) lead: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) lead_scope: Option<[u8; 32]>,
}

/// Raw ancestry is request-local. Do not log or serialize this structure.
#[derive(Clone)]
pub struct Session {
    /// Bounded caller session for accounting and trace lookups only.
    pub id: String,
    pub turn: Turn,
    pub kind: String,
    /// The chat a title helper works for. For display, never for routing.
    pub title_parent: Option<String>,
    /// The session that OpenCode or Codex says started this one. Claude Code
    /// names its subagents in `agent` and `parent_agent` instead.
    pub subagent_parent: Option<String>,
    pub agent: Option<String>,
    pub parent_agent: Option<String>,
    pub turn_id: String,
    pub thread_id: String,
    pub installation_id: String,
    seal_parent: Option<String>,
    seal_scope: Option<String>,
    rule_conversation: [u8; 32],
    conversation: [u8; 32],
    words: [u8; 32],
    prompt: [u8; 32],
}

fn digest(fields: &[&[u8]]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for field in fields {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field);
    }
    hash.finalize().into()
}

/// A helper may reuse both the main conversation ID and its first words. Its
/// separate identity cannot replace the lead or its rule history. A compaction
/// and a turn on Luna Reserve are steps of the conversation itself.
fn helper_root(kind: &str, root: [u8; 32]) -> [u8; 32] {
    match kind {
        "" | "compact" | "luna_reserve" => root,
        _ => digest(&[b"helper", &root, kind.as_bytes()]),
    }
}

fn header<'a>(h: &'a HeaderMap, name: &str) -> &'a str {
    h.get(name)
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
        .unwrap_or_default()
        .trim()
}

fn short(s: &str, limit: usize) -> &str {
    &s[..s.floor_char_boundary(limit.min(s.len()))]
}

pub(crate) fn session_ids(headers: &HeaderMap) -> (&str, &str) {
    let native = NATIVE
        .iter()
        .map(|s| header(headers, s))
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    let explicit = header(headers, "x-magpie-session");
    let id = if explicit.is_empty() {
        native
    } else {
        explicit
    };
    (short(id, 128), native)
}

impl Session {
    /// Use original headers and body for identity, restored input for turns.
    pub fn identify(headers: &HeaderMap, body: &[u8], request: &Request) -> Self {
        let get = |name: &str| header(headers, name);
        let (id, native) = session_ids(headers);
        let top: HashMap<String, &RawValue> = serde_json::from_slice(body).unwrap_or_default();
        let conversation = if native.is_empty() {
            digest(&[b"first", opening(&top).unwrap_or(body)])
        } else {
            digest(&[b"native", native.as_bytes()])
        };
        let meta = metadata(top.get("client_metadata").copied(), get(META));
        let kind = call_kind(headers, &meta.thread_source);
        let agent = short(get("x-claude-code-agent-id"), 128);
        let parent_agent = short(get("x-claude-code-parent-agent-id"), 128);
        let (turn, words) = inspect(request, conversation);
        let rule_conversation = helper_root(&kind, digest(&[native.as_bytes(), &words]));
        let parent = [meta.parent_thread_id.trim(), get(PARENT)]
            .into_iter()
            .find(|id| !id.is_empty());
        Self {
            seal_parent: parent.map(str::to_owned),
            seal_scope: None,
            turn,
            words,
            id: id.to_owned(),
            title_parent: title_parent(headers, &meta, &kind, id),
            subagent_parent: subagent_parent(headers, &meta, id),
            kind,
            conversation,
            rule_conversation,
            agent: (!agent.is_empty()).then(|| agent.to_owned()),
            parent_agent: (!agent.is_empty() && !parent_agent.is_empty())
                .then(|| parent_agent.to_owned()),
            turn_id: meta.turn_id,
            thread_id: meta.thread_id,
            installation_id: meta.installation_id,
            prompt: prompt_digest(id, request),
        }
    }

    /// A Codex task can name its parent without declaring a subagent.
    /// Keep this request-local lookup separate from display ancestry.
    pub fn seal_parent_id(&self) -> Option<&str> {
        self.seal_parent.as_deref()
    }

    /// During Evidence::answers, match this route as well as the caller key.
    pub fn seal_scope(&self) -> Option<&str> {
        self.seal_scope.as_deref()
    }

    pub(crate) fn for_answers(&self, scope: String) -> Self {
        Self {
            seal_scope: Some(scope),
            ..self.clone()
        }
    }
    pub(crate) fn seal_keys(&self, key_id: &str, scope: &str) -> impl Iterator<Item = SessionKey> {
        let mut current = self.key(key_id, scope);
        current.conversation = current.lead.take().unwrap_or(current.conversation);
        self.seal_parent_id()
            .into_iter()
            .map(move |parent| SessionKey {
                conversation: digest(&[b"native", parent.as_bytes()]),
                ..current
            })
            .chain(std::iter::once(current))
    }

    /// Supply an opaque gateway key ID (empty for local callers), never a secret.
    pub fn key(&self, key_id: &str, scope: &str) -> SessionKey {
        self.scoped(key_id, scope, self.conversation)
    }

    /// Opening words partition ruled routes, never the conversation digest
    /// or the scope used to look up the lead of a subagent.
    pub fn routing_key(&self, key_id: &str, scope: &str, ruled: bool) -> SessionKey {
        let mut key = self.scoped(key_id, scope, helper_root(&self.kind, self.conversation));
        if ruled {
            key.lead_scope = Some(key.scope);
            key.scope = digest(&[&key.scope, &self.words]);
        }
        key
    }

    /// Include every ancestor, even the groups without rules. Each path
    /// component is length-delimited, just like the other identity fields.
    pub fn rule_path_key(&self, key_id: &str, root: &str, nested: &[String]) -> SessionKey {
        let mut key = self.rule_key(key_id, root);
        for group in nested {
            key.scope = digest(&[b"nested", &key.scope, group.as_bytes()]);
        }
        key
    }

    pub fn rule_key(&self, key_id: &str, group: &str) -> SessionKey {
        self.scoped(key_id, group, self.rule_conversation)
    }

    fn scoped(&self, key_id: &str, scope: &str, root: [u8; 32]) -> SessionKey {
        let scope = digest(&[key_id.as_bytes(), scope.as_bytes()]);
        let lead = self.agent.as_ref().map(|_| root);
        let conversation = self
            .agent
            .as_ref()
            .map_or(root, |agent| digest(&[&root, agent.as_bytes()]));
        SessionKey {
            scope,
            conversation,
            lead,
            lead_scope: None,
        }
    }

    /// Only fill a missing key on a translated Chat or Responses request.
    pub fn prompt_cache_key(&self, route: &Candidate, request: &Request) -> Option<String> {
        let p = &route.provider;
        if request.cache_key.is_some()
            || matches!(route.credential, Credential::Account { .. })
            || p.account_only
            || p.is_vertex()
            || p.extra_body.contains_key("prompt_cache_key")
            || p.extra_body.contains_key("!prompt_cache_key")
        {
            return None;
        }
        let preset = p.preset.as_deref().unwrap_or_default();
        let host = host(route)?;
        let endpoint = moepie_protocol::quirks::Rules::new(&host, "", "");
        if endpoint.is_bedrock()
            || moepie_protocol::quirks::Rules::new("", preset, "").is_bedrock()
            || ((p.id.is_empty() || !preset.is_empty()) && !endpoint.is_openai_api())
        {
            return None;
        }
        let mut key = String::with_capacity(36);
        for (i, byte) in self.prompt[..16].iter().enumerate() {
            use std::fmt::Write;
            if matches!(i, 4 | 6 | 8 | 10) {
                key.push('-');
            }
            write!(key, "{byte:02x}").unwrap();
        }
        Some(key)
    }
}

/// The host this candidate's credential is used on: its plan and protocol
/// restriction come first. None for a plugin or without a valid address.
pub(crate) fn host(c: &Candidate) -> Option<String> {
    let p = &c.provider;
    let e = match &c.credential {
        Credential::Key(key) => Cow::Owned(p.endpoints_for(key)),
        _ => Cow::Borrowed(&p.endpoints),
    };
    // Only a decision-only provider uses this address as its host. A key
    // restriction can hide every protocol without making it decision-only.
    let decision_only = p.endpoints == Default::default()
        && *e == Default::default()
        && !matches!(&c.credential, Credential::Key(k) if k.protocol.is_some());
    [&e.chat, &e.responses, &e.anthropic, &e.gemini]
        .into_iter()
        .chain(decision_only.then_some(&p.decide))
        .flatten()
        .filter_map(|s| reqwest::Url::parse(s).ok())
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .find_map(|u| u.host_str().map(str::to_owned))
}

/// Keep the original bytes, including escaping and spacing inside a message.
fn opening<'a>(top: &HashMap<String, &'a RawValue>) -> Option<&'a [u8]> {
    #[derive(Deserialize)]
    struct Item {
        #[serde(default)]
        role: String,
    }
    for name in ["messages", "contents", "input"] {
        let Some(raw) = top.get(name) else { continue };
        let Ok(items) = serde_json::from_str::<Vec<&RawValue>>(raw.get()) else {
            continue;
        };
        if items.is_empty() {
            continue;
        }
        let first = items
            .iter()
            .find(|v| {
                serde_json::from_str::<Item>(v.get())
                    .is_ok_and(|m| m.role == "user" || (name == "contents" && m.role.is_empty()))
            })
            .unwrap_or(&items[0]);
        return Some(first.get().as_bytes());
    }
    top.get("input").map(|v| v.get().as_bytes())
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Metadata {
    turn_id: String,
    thread_id: String,
    thread_source: String,
    parent_thread_id: String,
    forked_from_thread_id: String,
    installation_id: String,
}
fn metadata(raw: Option<&RawValue>, fallback: &str) -> Metadata {
    let fields = raw
        .and_then(|r| serde_json::from_str::<Value>(r.get()).ok())
        .unwrap_or_default();
    let get = |name: &str| fields[name].as_str().unwrap_or_default().to_owned();
    let mut projected = String::new();
    if let Some(meta) = fields.get(META) {
        let parsed = match meta {
            Value::String(s) => serde_json::from_str(s),
            v => serde_json::from_value(v.clone()),
        };
        if let Ok(m) = parsed {
            return m;
        }
    } else {
        let mut parent = get("parent_thread_id");
        if parent.is_empty() {
            parent = get(PARENT);
        }
        let m = Metadata {
            turn_id: get("turn_id"),
            thread_id: get("thread_id"),
            thread_source: get("thread_source"),
            parent_thread_id: parent,
            forked_from_thread_id: get("forked_from_thread_id"),
            installation_id: get("installation_id"),
        };
        if !m.thread_source.is_empty()
            || !m.parent_thread_id.is_empty()
            || !m.forked_from_thread_id.is_empty()
        {
            return m;
        }
        projected = m.turn_id;
    }
    let mut m: Metadata = serde_json::from_str(fallback).unwrap_or_default();
    if !projected.is_empty() {
        m.turn_id = projected;
    }
    m
}

/// Only title helpers inherit the chat they came from. A fork made by the user
/// carries the same ancestry and stays a conversation of its own.
fn title_parent(h: &HeaderMap, meta: &Metadata, kind: &str, id: &str) -> Option<String> {
    if !matches!(
        kind,
        "thread_title" | "thread_title_reconsideration" | "title_generation"
    ) {
        return None;
    }
    [
        meta.parent_thread_id.as_str(),
        &meta.forked_from_thread_id,
        header(h, PARENT),
    ]
    .into_iter()
    .map(str::trim)
    .find(|s| !s.is_empty() && *s != id && s.len() <= 128 && !s.contains(['\r', '\n', '\t']))
    .map(str::to_owned)
}

/// OpenCode's parent headers count only beside its own session ID.
fn subagent_parent(h: &HeaderMap, meta: &Metadata, id: &str) -> Option<String> {
    let child = header(h, "x-opencode-session-id");
    let (own, parent) = if !child.is_empty() {
        let parent = ["x-opencode-parent-session-id", "x-parent-session-id"]
            .map(|name| header(h, name))
            .into_iter()
            .find(|s| !s.is_empty());
        (child, parent.unwrap_or_default())
    } else if meta.thread_source == "subagent" && header(h, "x-claude-code-agent-id").is_empty() {
        let own = header(h, "x-opencode-session");
        let own = if own.is_empty() { id } else { own };
        (own, meta.parent_thread_id.trim())
    } else {
        return None;
    };
    (!parent.is_empty() && parent != own).then(|| parent.to_owned())
}

fn call_kind(h: &HeaderMap, source: &str) -> String {
    let get = |k: &str| header(h, k);
    let special = |s: &str| !matches!(s.trim(), "" | "user" | "subagent");
    let kind = if !get("x-openai-subagent").is_empty() {
        get("x-openai-subagent")
    } else if !get("x-openai-memgen-request").is_empty() {
        "memgen"
    } else if special(source) {
        source.trim()
    } else if let Ok(v) = serde_json::from_str::<Value>(get(META))
        && let Some(s) = v["thread_source"].as_str()
        && special(s)
    {
        return short(s.trim(), 40).into();
    } else if !matches!(
        get("x-deepseek-harness-compact")
            .to_ascii_lowercase()
            .as_str(),
        "" | "0" | "false" | "no" | "off"
    ) {
        "compact"
    } else {
        match get("user-agent") {
            "magpie-search/1" => "web_search",
            "magpie-vision/1" => "vision",
            "magpie-router/1" => "routing",
            _ if !get("x-openai-codex-luna-reserve").is_empty() => "luna_reserve",
            _ => "",
        }
    };
    short(kind, 40).into()
}

fn prompt_digest(id: &str, req: &Request) -> [u8; 32] {
    let mut hash = Sha256::new();
    if !id.is_empty() {
        hash.update(b"session\0");
        hash.update(id);
        return hash.finalize().into();
    }
    hash.update(b"first\0");
    if let Some(m) = req.turns.iter().find(|m| m.role == Role::User) {
        for p in &m.parts {
            let fields: [&str; 5] = match &p.content {
                Content::Text(s) => ["text", s, "", "", ""],
                Content::Image { url, .. } => {
                    match url.strip_prefix("data:").and_then(|s| s.split_once(',')) {
                        Some((mime, data)) => [
                            "image",
                            "",
                            mime.strip_suffix(";base64").unwrap_or(mime),
                            data,
                            "",
                        ],
                        None => ["image", "", &p.media_type, "", url],
                    }
                }
                Content::File {
                    media_type, data, ..
                } => ["file", "", media_type, data, ""],
                Content::Thinking(s) => ["thinking", s, "", "", ""],
                Content::Redacted(_) => ["thinking", "", "", "", ""],
                Content::Call { .. } => ["tool_call", "", "", "", ""],
                Content::Result { parts, .. } => {
                    let text = parts
                        .iter()
                        .filter_map(|part| match &part.content {
                            Content::Text(s) => Some(s.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    hash.update(b"tool_result\0");
                    hash.update(text);
                    hash.update([0; 4]);
                    continue;
                }
            };
            for field in fields {
                hash.update(field);
                hash.update([0]);
            }
        }
    }
    hash.finalize().into()
}

/// The turn, and a digest of what the user opened with. An opening without words
/// of the user's own, such as an image, goes by the conversation and its first
/// message as sent: a later caption must not change its identity.
fn inspect(req: &Request, conversation: [u8; 32]) -> (Turn, [u8; 32]) {
    let mut turn = Turn::default();
    let (mut answered, mut results) = (false, false);
    let (mut first, mut closed) = (None, false);
    let mut words = None;
    for m in &req.turns {
        if m.role == Role::Assistant {
            closed |= first.is_some();
            answered = true;
            results = false;
            continue;
        }
        first.get_or_insert(m);
        let (mut said, mut image, mut result) = (false, false, false);
        let mut hash = Sha256::new();
        for p in &m.parts {
            match &p.content {
                Content::Text(text) if words.is_none() || !said => {
                    let w = user_words(text);
                    if !w.is_empty() {
                        if words.is_none() {
                            if said {
                                hash.update(b"\n");
                            }
                            hash.update(w.as_bytes());
                        }
                        said = true;
                    }
                }
                Content::Image { .. } => image = true,
                Content::Result { .. } => result = true,
                _ => {}
            }
        }
        if said && !closed && words.is_none() {
            words = Some(hash.finalize().into());
        }
        if result {
            turn.within = true;
            results = true;
        } else if results && image {
            turn.within = true;
        } else if said
            || image
            || m.parts
                .iter()
                .any(|p| matches!(p.content, Content::File { .. }))
        {
            turn.number += 1;
            turn.within = false;
        } else if answered {
            turn.within = turn.number > 0;
        }
        answered = false;
    }
    let words = words.unwrap_or_else(|| {
        let mut h = Sha256::new();
        h.update(conversation);
        for part in first.into_iter().flat_map(|m| &m.parts) {
            if let Content::Text(t) = &part.content {
                h.update(t);
            }
        }
        h.finalize().into()
    });
    (turn, words)
}

pub(crate) fn user_words(text: &str) -> Cow<'_, str> {
    let mut clean = String::new();
    let mut tail = text;
    while let Some((before, after)) = tail.split_once("<system-reminder") {
        let Some((_, rest)) = after.split_once("</system-reminder>") else {
            break;
        };
        clean.push_str(before);
        tail = rest;
    }
    if clean.is_empty() {
        return Cow::Borrowed(words_in(tail));
    }
    clean.push_str(tail);
    Cow::Owned(words_in(&clean).to_owned())
}

fn words_in(text: &str) -> &str {
    const INJECTED: &[&str] = &[
        "<system-reminder",
        "<environment_context>",
        "<user_instructions>",
        "<turn_aborted>",
        "<user_shell_command>",
        "<subagent_notification>",
        "<in-app-browser-context",
        "<external_codex_apps_open_page>",
        "<task-notification>",
        "<subagent-notification>",
        "<plugin_reference>",
        "Available agent types for the Agent tool:",
        "Available agent types and the tools they have access to:",
        "New agent types are now available for the Agent tool:",
        "The TodoWrite tool hasn't been used recently.",
        "The task tools haven't been used recently.",
        "Conversation rewind applied.",
        "Workspace rewind applied.",
    ];
    let mut s = text.trim();
    for (offset, _) in s.rmatch_indices("## My request") {
        if (offset == 0 || s.as_bytes()[offset - 1] == b'\n')
            && let Some(rest) = s[offset..]
                .strip_prefix("## My request:")
                .or_else(|| s[offset..].strip_prefix("## My request for Codex:"))
        {
            s = rest.trim();
            break;
        }
    }
    if INJECTED.iter().any(|p| s.starts_with(p))
        || (s.starts_with("# ")
            && s.contains('\n')
            && s.split_whitespace()
                .nth(1)
                .is_some_and(|v| v.ends_with(".md"))
            && s.lines()
                .next()
                .is_some_and(|v| v.contains(".md instructions for ")))
    {
        return "";
    }
    s
}

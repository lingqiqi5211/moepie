//! Session identity across HTTP and socket turns. Never forward raw metadata
//! to OpenCode. Only the derived session and parent IDs leave this layer.
use axum::http::HeaderMap;
use moepie_protocol::quirks::Rules;
use serde::Deserialize;
use serde_json::Value;

const SESSION: &[&str] = &[
    "x-opencode-session-id",
    "x-opencode-session",
    "x-magpie-session",
    "x-session-affinity",
    "x-session-id",
    "session_id",
    "session-id",
    "x-claude-code-session-id",
    "x-conversation-id",
    "x-deepseek-harness-session-id",
];
const PARENT: &[&str] = &["x-opencode-parent-session-id", "x-parent-session-id"];
const AGENT: &str = "x-claude-code-agent-id";
const OF: &str = "x-claude-code-parent-agent-id";
const META: &str = "x-codex-turn-metadata";
const PROJECT: &str = "x-opencode-project";

pub(super) fn session_header(key: &str) -> bool {
    SESSION.contains(&key) || matches!(key, "thread-id" | "conversation_id")
}

pub(super) fn allowed() -> impl Iterator<Item = &'static str> {
    SESSION
        .iter()
        .chain(PARENT)
        .copied()
        .chain([AGENT, OF, META, PROJECT])
}

#[derive(Deserialize)]
struct Client {
    client_metadata: Value,
}
fn parent(h: &str, body: &[u8]) -> Option<String> {
    let read = |s: &str| serde_json::from_str::<Value>(s).ok();
    let metadata = serde_json::from_slice::<Client>(body)
        .ok()
        .and_then(|c| {
            let m = c.client_metadata;
            match m.get(META) {
                Some(Value::String(s)) => read(s),
                Some(value) => Some(value.clone()),
                None => m.get("thread_source").is_some().then_some(m),
            }
        })
        .or_else(|| read(h))?;
    if metadata["thread_source"] != "subagent" {
        return None;
    }
    metadata
        .get("parent_thread_id")
        .or_else(|| metadata.get("x-codex-parent-thread-id"))?
        .as_str()
        .map(|s| s.trim().into())
}

pub(crate) struct Extracted {
    pub id: String,
    pub parent: String,
    pub project: String,
    pub is_opencode: bool,
}

pub(crate) fn extract(r: Rules<'_>, incoming: &HeaderMap, body: &[u8]) -> Extracted {
    let get = |k: &str| {
        incoming
            .get(k)
            .and_then(|s| s.to_str().ok())
            .unwrap_or_default()
            .trim()
    };
    let first = |keys: &[&str]| {
        keys.iter()
            .map(|s| get(s))
            .find(|v| !v.is_empty())
            .unwrap_or_default()
    };
    let mut id = first(SESSION).to_owned();
    if id.is_empty() {
        id = r.session_seed(body);
    }
    let is_opencode = r
        .client_headers()
        .iter()
        .any(|(key, _)| *key == "x-opencode-client");
    if !is_opencode {
        return Extracted {
            id,
            parent: String::new(),
            project: String::new(),
            is_opencode: false,
        };
    }
    let mut root = String::new();
    if !get(SESSION[0]).is_empty() {
        root = first(PARENT).into();
    } else if !get(AGENT).is_empty() {
        let agent = |s: &str| format!("{id}\0agent\0{}", &s[..s.len().min(128)]);
        root = if get(OF).is_empty() {
            id.clone()
        } else {
            agent(get(OF))
        };
        id = agent(get(AGENT));
    } else if let Some(p) = parent(get(META), body) {
        root = p;
    }
    Extracted {
        id,
        parent: root,
        project: get(PROJECT).to_owned(),
        is_opencode: true,
    }
}

pub(super) fn headers(
    r: Rules<'_>,
    incoming: &HeaderMap,
    body: &[u8],
) -> Vec<(&'static str, String)> {
    let extracted = extract(r, incoming, body);
    let nonce = crate::translate::identity().0;
    if !extracted.is_opencode {
        return r.session_headers(&extracted.id, "", "", &nonce);
    }
    r.session_headers(&extracted.id, &extracted.parent, &extracted.project, &nonce)
}

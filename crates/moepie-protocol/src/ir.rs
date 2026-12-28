//! Protocol-independent values. Wire keys and IO stay in the codecs and gateway.
use serde_json::Value;
use std::collections::HashMap;

#[derive(Default)]
pub struct Request {
    /// Keep system block boundaries until the destination codec flattens them.
    pub instructions: Vec<Part>,
    pub turns: Vec<Turn>,
    pub tools: Vec<Tool>,
    /// Restore only names that the caller declared, never split arbitrary `__` names.
    pub aliases: HashMap<String, ToolAlias>,
    pub choice: Option<Choice>,
    pub parallel: Option<bool>,
    pub max_tokens: Option<u64>,
    pub stop_sequences: Vec<String>,
    /// A client can explicitly disable reasoning or enable it without an effort.
    pub thinking: Option<bool>,
    /// Responses allows longer cache retention unless it requests in_memory.
    pub hour_marks: bool,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub effort: Option<String>,
    /// Lowest advertised effort for a Gemini-compatible Chat request with thinking off.
    pub off_level: Option<String>,
    pub tier: Option<String>,
    pub cache_key: Option<String>,
    /// A flattened JSON schema or JSON object constraint.
    pub format: Option<Value>,
    pub web_search: bool,
    /// Native declarations and generation options without a portable equivalent.
    pub google_tools: Vec<Value>,
    pub generation: serde_json::Map<String, Value>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Function,
    Custom,
    ClientSearch,
}

pub struct ToolAlias {
    pub namespace: String,
    pub name: String,
    pub kind: ToolKind,
}

#[derive(Clone)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub schema: Option<Value>,
    pub strict: Option<bool>,
    pub cache: Option<CacheBoundary>,
}

pub enum Choice {
    Auto,
    None,
    Required,
    Named(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

pub struct Turn {
    pub role: Role,
    pub parts: Vec<Part>,
}

pub struct Part {
    pub content: Content,
    pub cache: Option<CacheBoundary>,
    pub signature: Option<Opaque>,
    /// Generated locally so a destination can supply its own placeholder.
    pub interrupted: bool,
    /// Name on a detached result, or media type of a remote image.
    pub result_name: String,
    pub media_type: String,
}

impl From<Content> for Part {
    fn from(content: Content) -> Self {
        Self {
            content,
            cache: None,
            signature: None,
            interrupted: false,
            result_name: String::new(),
            media_type: String::new(),
        }
    }
}

#[derive(Clone)]
pub struct CacheBoundary {
    pub ttl: Option<String>,
}

/// Only the issuing codec can interpret or replay this data.
pub struct Opaque {
    pub issuer: String,
    pub data: String,
}

pub enum Content {
    Text(String),
    Image {
        url: String,
        detail: String,
    },
    File {
        media_type: String,
        data: String,
        file_id: String,
    },
    Thinking(String),
    Redacted(Opaque),
    Call {
        id: String,
        name: String,
        arguments: String,
    },
    Result {
        call_id: String,
        parts: Vec<Part>,
        failed: bool,
    },
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    #[default]
    End,
    Tools,
    Limit,
    Filter,
}

/// A Chat plugin can collect one cumulative snapshot for earlier steps.
/// Keep this separate from the current prompt and all client-facing counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Deferred {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Deferred {
    /// Only distinct upstream segments add together. Within a segment the
    /// latest reported snapshot replaces the previous one.
    pub fn after(self, previous: Option<Self>) -> Self {
        let p = previous.unwrap_or_default();
        Self {
            input: p.input.saturating_add(self.input),
            output: p.output.saturating_add(self.output),
            cache_read: p.cache_read.saturating_add(self.cache_read),
            cache_write: p.cache_write.saturating_add(self.cache_write),
        }
    }
}

/// Input includes cached tokens. Output includes reasoning. Missing provider
/// counters are distinct from zero, including on an early usage snapshot.
#[derive(Default, Clone, Copy)]
pub struct Usage {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub cache_write_1h: Option<u64>,
    pub reasoning: Option<u64>,
    pub deferred: Option<Deferred>,
    pub cache_unknown: bool,
}

impl Usage {
    pub fn cache_not_counted(&self) -> bool {
        self.cache_unknown
            && self.cache_read.unwrap_or(0) == 0
            && self.cache_write.unwrap_or(0) == 0
    }

    pub fn update(&mut self, later: Self) {
        self.input = later.input.or(self.input);
        self.output = later.output.or(self.output);
        self.cache_read = later.cache_read.or(self.cache_read);
        self.cache_write = later.cache_write.or(self.cache_write);
        self.cache_write_1h = later.cache_write_1h.or(self.cache_write_1h);
        self.reasoning = later.reasoning.or(self.reasoning);
        self.deferred = later.deferred.or(self.deferred);
        self.cache_unknown |= later.cache_unknown;
    }
}

#[derive(Default)]
pub struct Search {
    pub queries: Vec<String>,
    pub hits: Vec<(String, String)>,
}

/// Call indexes are dense within one generation. The decoder maps wire IDs
/// and sparse indexes before the collector sees any fragments.
pub enum Event {
    Start(String),
    Text(String),
    ThinkingStart,
    Thinking(String),
    Signature(Opaque),
    Redacted(Opaque),
    TextSignature(String),
    Image {
        mime: String,
        data: String,
    },
    Search(Search),
    Call {
        index: usize,
        id: String,
        name: String,
    },
    Arguments {
        index: usize,
        delta: String,
    },
    Usage(Usage),
    Stop(Stop),
    Complete,
}

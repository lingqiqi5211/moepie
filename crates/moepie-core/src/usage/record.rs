/// Persistent metadata only. Never put raw keys, headers or bodies here.
/// Times are measured from the start of the request in milliseconds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    pub operation: String,
    pub route_id: i64,
    /// RFC 3339 with the original UTC offset, including subsecond precision.
    pub time: String,
    pub agent: String,
    pub provider: String,
    pub host: String,
    pub provider_key_id: String,
    pub provider_key_name: String,
    pub provider_account: String,
    pub caller_key_id: String,
    pub caller_key_name: String,
    pub caller_issuer_id: String,
    pub session_provider: String,
    pub session_account: String,
    pub session_official_login: bool,
    pub model: String,
    pub requested: String,
    pub served: String,
    pub upstream: String,
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    /// Included in `cache_write`.
    pub cache_write_1h: i64,
    pub cache_unknown: bool,
    pub reasoning: i64,
    pub effort: String,
    pub tier_asked: String,
    pub tier_sent: String,
    pub tier_served: String,
    pub ms: i64,
    pub ttft_ms: i64,
    pub first_text_ms: i64,
    pub compaction: Option<bool>,
    pub first_reasoning_ms: i64,
    pub reasoning_hidden: bool,
    pub sent_ms: i64,
    pub own_ms: i64,
    pub masking_ms: i64,
    pub retried_ms: i64,
    pub queued_ms: i64,
    pub flow_ms: i64,
    pub status: i64,
    pub error: String,
    pub err_type: String,
    pub request_id: String,
    pub response_id: String,
    pub endpoint: String,
    pub stop: String,
    pub session: String,
    pub native_session: String,
    pub subagent: String,
    pub parent_agent: String,
    pub rejected: bool,
    pub tries: i64,
    pub handed_on: bool,
    pub up_bytes: i64,
    pub plain_bytes: i64,
    pub down_bytes: i64,
    pub image_files_saved: i64,
    pub image_files: i64,
    pub up_parts: Option<UpParts>,
    pub socket: bool,
    pub kind: String,
    pub via: String,
    pub archive: String,
    pub computer: String,
    pub source: String,
    pub cost: Option<f64>,
    pub credits: Option<f64>,
    /// Management dimensions. The legacy file has neither. An account ID
    /// always comes from the caller, never from a display name or email.
    pub app: String,
    pub account_id: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UpParts {
    pub system: i64,
    pub tools: i64,
    pub images: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decode {
    pub tokens: i64,
    pub ms: i64,
}

/// Final timing captured at the end of the reply, before queuing.
#[derive(Debug)]
pub struct CompletedCall {
    pub(super) record: Record,
    pub(super) decode: Option<Decode>,
}

impl CompletedCall {
    pub fn record(&self) -> &Record {
        &self.record
    }

    pub fn decode(&self) -> Option<Decode> {
        self.decode
    }
}

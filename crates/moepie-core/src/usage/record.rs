use serde::{Deserialize, Serialize};

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// Persistent metadata only. Never put raw keys, headers or bodies here.
/// Times are measured from the start of the request in milliseconds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub operation: String,
    #[serde(skip_serializing_if = "is_default")]
    pub route_id: i64,
    /// RFC 3339 with the original UTC offset, including subsecond precision.
    #[serde(rename = "t")]
    pub time: String,
    pub agent: String,
    pub provider: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub host: String,
    #[serde(rename = "providerKeyId", skip_serializing_if = "String::is_empty")]
    pub provider_key_id: String,
    #[serde(rename = "providerKeyName", skip_serializing_if = "String::is_empty")]
    pub provider_key_name: String,
    #[serde(rename = "providerAccount", skip_serializing_if = "String::is_empty")]
    pub provider_account: String,
    #[serde(rename = "callerKeyId", skip_serializing_if = "String::is_empty")]
    pub caller_key_id: String,
    #[serde(rename = "callerKeyName", skip_serializing_if = "String::is_empty")]
    pub caller_key_name: String,
    #[serde(rename = "callerIssuerId", skip_serializing_if = "String::is_empty")]
    pub caller_issuer_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session_provider: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session_account: String,
    #[serde(skip_serializing_if = "is_default")]
    pub session_official_login: bool,
    pub model: String,
    #[serde(rename = "req", skip_serializing_if = "String::is_empty")]
    pub requested: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub served: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub upstream: String,
    #[serde(rename = "in")]
    pub input: i64,
    #[serde(rename = "out")]
    pub output: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    /// Included in `cache_write`.
    #[serde(skip_serializing_if = "is_default")]
    pub cache_write_1h: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub cache_unknown: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub reasoning: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub effort: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tier_asked: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tier_sent: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tier_served: String,
    pub ms: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub ttft_ms: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub first_text_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compaction: Option<bool>,
    #[serde(skip_serializing_if = "is_default")]
    pub first_reasoning_ms: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub reasoning_hidden: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub sent_ms: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub own_ms: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub masking_ms: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub retried_ms: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub queued_ms: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub flow_ms: i64,
    pub status: i64,
    #[serde(rename = "err", skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub err_type: String,
    #[serde(rename = "rid", skip_serializing_if = "String::is_empty")]
    pub request_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub response_id: String,
    #[serde(rename = "ep", skip_serializing_if = "String::is_empty")]
    pub endpoint: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stop: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub native_session: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub subagent: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub parent_agent: String,
    #[serde(skip_serializing_if = "is_default")]
    pub rejected: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub tries: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub handed_on: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub up_bytes: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub plain_bytes: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub down_bytes: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub image_files_saved: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub image_files: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub up_parts: Option<UpParts>,
    #[serde(rename = "ws", skip_serializing_if = "is_default")]
    pub socket: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub via: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub archive: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub computer: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credits: Option<f64>,
    /// Original provider ID for pricing and wire lookup on a renamed query row.
    #[serde(skip)]
    pub priced_as: Option<String>,
    /// Management dimensions. The legacy file has neither. An account ID
    /// always comes from the caller, never from a display name or email.
    #[serde(skip)]
    pub app: String,
    #[serde(skip)]
    pub account_id: String,
    /// Optional route detail, loaded by `Ledger::request` only. Legacy rows
    /// can carry a count in `tries` without any attempt details.
    #[serde(skip)]
    pub attempts: Vec<Attempt>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    pub id: String,
    pub provider_id: String,
    pub model: String,
    pub started_at: String,
    pub status: Option<u16>,
    pub elapsed_ms: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tier_sent: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tier_served: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpParts {
    #[serde(skip_serializing_if = "is_default")]
    pub system: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub tools: i64,
    #[serde(skip_serializing_if = "is_default")]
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
    pub(super) started: jiff::Timestamp,
    pub(super) record: Record,
    pub(super) decode: Option<Decode>,
}

impl CompletedCall {
    pub fn started(&self) -> jiff::Timestamp {
        self.started
    }

    pub fn record(&self) -> &Record {
        &self.record
    }

    pub fn decode(&self) -> Option<Decode> {
        self.decode
    }
}

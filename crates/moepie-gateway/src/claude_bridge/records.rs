//! A Claude Code record is an envelope around a Messages reply. The gateway
//! still owns Messages decoding, client framing and ledger accounting.
use moepie_core::{accounts::claude::Limit, clock::Timestamp};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, io};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt};

pub(super) const USAGE: [&str; 4] = [
    "input_tokens",
    "output_tokens",
    "cache_read_input_tokens",
    "cache_creation_input_tokens",
];

pub(super) fn usage_count(usage: &Value, key: &str) -> Option<u64> {
    let count = usage[key].as_u64();
    if key != "cache_creation_input_tokens" {
        return count;
    }
    let parts = &usage["cache_creation"];
    let short = parts["ephemeral_5m_input_tokens"].as_u64();
    let hour = parts["ephemeral_1h_input_tokens"].as_u64();
    if short.is_some() || hour.is_some() {
        return count.max(Some(
            short
                .unwrap_or_default()
                .saturating_add(hour.unwrap_or_default()),
        ));
    }
    count
}

const DURATIONS: [&str; 2] = ["ephemeral_1h_input_tokens", "ephemeral_5m_input_tokens"];

/// Cumulative snapshots for one upstream message. Rows may repeat or omit
/// counters. Keep only the numeric fields, never a copy of the transcript.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Counters {
    totals: [u64; USAGE.len()],
    creation: [Option<u64>; DURATIONS.len()],
}

impl Counters {
    pub(super) fn observe(&mut self, usage: &Value) {
        for (part, key) in self.creation.iter_mut().zip(DURATIONS) {
            *part = (*part).max(usage["cache_creation"][key].as_u64());
        }
        for (count, key) in self.totals.iter_mut().zip(USAGE) {
            let mut observed = usage_count(usage, key).unwrap_or_default();
            if key == "cache_creation_input_tokens" {
                let known = self
                    .creation
                    .into_iter()
                    .flatten()
                    .fold(0, u64::saturating_add);
                observed = observed.max(known);
            }
            *count = (*count).max(observed);
        }
    }

    pub(super) fn add_since(&self, sent: &Self, message: &mut Value) {
        let usage = &mut message["usage"];
        if !usage.is_object() {
            *usage = serde_json::json!({});
        }
        let mut writes = 0;
        for (i, key) in USAGE.into_iter().enumerate() {
            let delta = self.totals[i].saturating_sub(sent.totals[i]);
            let current = usage_count(usage, key).unwrap_or_default();
            usage[key] = current.saturating_add(delta).into();
            if key == "cache_creation_input_tokens" {
                writes = delta;
            }
        }
        // A later snapshot can classify tokens already sent without a TTL.
        // It cannot add those tokens to the next reply a second time.
        let mut deltas = self.creation;
        for (value, prior) in deltas.iter_mut().zip(sent.creation) {
            if let Some(count) = value {
                *count = count.saturating_sub(prior.unwrap_or_default()).min(writes);
                writes -= *count;
            }
        }
        if !deltas.iter().flatten().any(|count| *count > 0) {
            return;
        }
        let creation = &mut usage["cache_creation"];
        if !creation.is_object() {
            *creation = serde_json::json!({});
        }
        for (key, delta) in DURATIONS.into_iter().zip(deltas) {
            if let Some(delta) = delta {
                let current = creation[key].as_u64().unwrap_or_default();
                creation[key] = current.saturating_add(delta).into();
            }
        }
    }
}

const MAX_RECORD: usize = moepie_protocol::reply::LIMIT;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Record {
    StreamEvent {
        event: Value,
    },
    Assistant {
        message: Value,
        #[serde(default, rename = "isSidechain")]
        sidechain: bool,
    },
    RateLimitEvent {
        rate_limit_info: Windows,
    },
    Result {
        subtype: String,
        #[serde(default)]
        is_error: bool,
        api_error_status: Option<u16>,
        result: Option<Value>,
        #[serde(default)]
        errors: Vec<String>,
        structured_output: Option<Value>,
    },
    #[serde(other)]
    Housekeeping,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Failure {
    pub status: axum::http::StatusCode,
    pub message: &'static str,
}

impl Failure {
    pub(super) fn new(
        status: Option<u16>,
        diagnostic: impl Iterator<Item = impl AsRef<str>>,
    ) -> Self {
        use axum::http::StatusCode as Status;
        let explicit = status
            .and_then(|status| Status::from_u16(status).ok())
            .filter(|status| status.is_client_error() || status.is_server_error());
        // Only recognized categories leave the child. Its raw diagnostic may
        // include a user's input, paths, account data or credentials.
        for text in diagnostic {
            let text = text.as_ref();
            let lower = text.to_ascii_lowercase();
            let found = if [
                "not logged in · please run /login",
                "login expired · please run /login",
                "oauth session expired and could not be refreshed",
                "oauth token revoked",
                "oauth access token has been revoked",
                "failed to authenticate. api error: 401",
                "please run /login · api error: 401",
                "authentication required · sign in again to continue",
            ]
            .iter()
            .any(|hint| lower.contains(hint))
            {
                Some((
                    Status::UNAUTHORIZED,
                    "Claude Code is no longer signed in; sign in again in magpie",
                ))
            } else if restricted(explicit, &lower) {
                return Self {
                    status: Status::FORBIDDEN,
                    message: "This organization has been disabled for Claude Code",
                };
            } else if [
                "usage limit",
                "quota reached",
                "quota exceeded",
                "limit resets",
                "hit your limit",
                "reached your limit",
            ]
            .iter()
            .any(|hint| lower.contains(hint))
            {
                Some((Status::TOO_MANY_REQUESTS, "Claude Code usage limit reached"))
            } else if moepie_core::outage::exceeds_context(text) {
                Some((Status::BAD_REQUEST, "Prompt is too long"))
            } else {
                None
            };
            if let Some((status, message)) = found
                && explicit.is_none_or(|reported| reported == status)
            {
                return Self { status, message };
            }
        }
        Self {
            status: explicit.unwrap_or(Status::BAD_GATEWAY),
            message: "Claude Code reported a model request failure",
        }
    }
}

fn restricted(status: Option<axum::http::StatusCode>, diagnostic: &str) -> bool {
    use axum::http::StatusCode as Status;
    if matches!(status, None | Some(Status::BAD_REQUEST | Status::FORBIDDEN))
        && diagnostic.contains("this organization has been disabled")
    {
        return true;
    }
    if !matches!(status, None | Some(Status::FORBIDDEN)) {
        return false;
    }
    let diagnostic = diagnostic.replace('’', "'");
    [
        "account is on hold and can't use claude",
        "account is on hold and cannot use claude",
        "organization has disabled claude subscription access",
        "oauth authentication is currently not allowed for this organization",
        "account can't receive replies from claude",
        "account can't receive responses from claude",
        "account cannot receive replies from claude",
        "account cannot receive responses from claude",
    ]
    .iter()
    .any(|hint| diagnostic.contains(hint))
}

pub(super) async fn next(
    reader: &mut (impl AsyncBufRead + Unpin),
    buffer: &mut Vec<u8>,
) -> io::Result<Option<Record>> {
    loop {
        buffer.clear();
        if (&mut *reader)
            .take((MAX_RECORD + 1) as u64)
            .read_until(b'\n', buffer)
            .await?
            == 0
        {
            return Ok(None);
        }
        if buffer.len() > MAX_RECORD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "oversized Claude Code record",
            ));
        }
        if buffer.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        return serde_json::from_slice(buffer).map(Some).map_err(|_| {
            // The child may print request or account data on a malformed line.
            io::Error::new(io::ErrorKind::InvalidData, "invalid Claude Code record")
        });
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Windows {
    status: Option<String>,
    rate_limit_type: Option<String>,
    utilization: Option<f64>,
    resets_at: Option<i64>,
    #[serde(default)]
    unified_windows: BTreeMap<String, Window>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    utilization: Option<f64>,
    resets_at: Option<i64>,
    status: Option<String>,
}

impl Windows {
    pub(super) fn limits(&self) -> Vec<Limit<'_>> {
        let current = self.rate_limit_type.as_deref();
        let mut limits = self
            .unified_windows
            .iter()
            .filter_map(|(name, w)| {
                let inherited = (Some(name.as_str()) == current)
                    .then_some(self.status.as_deref())
                    .flatten();
                limit(
                    name,
                    w.utilization,
                    w.resets_at,
                    w.status.as_deref().or(inherited),
                )
            })
            .collect::<Vec<_>>();
        if let Some(name) = current
            && !self.unified_windows.contains_key(name)
        {
            limits.extend(limit(
                name,
                self.utilization,
                self.resets_at,
                self.status.as_deref(),
            ));
        }
        limits
    }
}

fn limit<'a>(
    name: &'a str,
    used: Option<f64>,
    resets: Option<i64>,
    status: Option<&str>,
) -> Option<Limit<'a>> {
    let used = used.or((status == Some("rejected")).then_some(1.0))?;
    if !used.is_finite() || used < 0.0 {
        return None;
    }
    Some(Limit {
        kind: name,
        used,
        resets: resets
            .filter(|&at| at > 0)
            .and_then(|at| Timestamp::from_second(at).ok()),
    })
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_records.rs"]
mod tests;

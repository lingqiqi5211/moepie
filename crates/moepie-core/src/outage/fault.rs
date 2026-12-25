use super::{
    Vendor,
    body::{self, ErrorBody, parse},
};
use reqwest::header::HeaderMap;
use serde_json::Value;

/// What a reply says went wrong, before anyone decides whom to blame.
pub struct Fault {
    pub status: u16,
    pub refusal: Option<String>,
}

impl Fault {
    pub fn chat_output(choice: &Value) -> bool {
        body::delta_output(choice)
    }
    pub fn empty(value: &Value) -> bool {
        body::empty(value)
    }
    /// Inspect a record already decoded by the stream observer. Earlier output
    /// makes an empty completion summary legitimate, never an explicit error.
    pub fn event(
        vendor: Vendor,
        name: Option<&str>,
        raw: &[u8],
        value: &Value,
        prior: bool,
    ) -> Option<Self> {
        let event = body::StreamEvent {
            name: name.unwrap_or_default(),
            prior,
        };
        body::assess(vendor, 200, raw, Some(event), value).map(Self::from)
    }
    pub fn whole(
        vendor: Vendor,
        status: u16,
        headers: &HeaderMap,
        raw: &[u8],
        value: &Value,
    ) -> Option<Self> {
        let status = body::effective_status(status, headers);
        body::assess(vendor, status, raw, None, value).map(Self::from)
    }
}

impl From<body::Verdict> for Fault {
    fn from(found: body::Verdict) -> Self {
        Self {
            status: found.status,
            refusal: found.refusal,
        }
    }
}

fn summary(error: ErrorBody) -> Fault {
    Fault {
        status: error.status,
        refusal: error.refusal,
    }
}

/// Inspect a whole reply or the SSE prefix received so far.
pub fn fault(vendor: Vendor, status: u16, headers: &HeaderMap, body: &[u8]) -> Option<Fault> {
    ErrorBody::read(vendor, status, headers, body).map(summary)
}

/// Inspect one SSE record. Even an unnamed record uses stream semantics.
pub fn event_fault(vendor: Vendor, event: Option<&str>, data: &[u8]) -> Option<Fault> {
    parse(vendor, 200, data, Some(event.unwrap_or_default())).map(summary)
}

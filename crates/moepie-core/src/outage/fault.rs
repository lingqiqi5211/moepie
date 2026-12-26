use super::{
    Vendor,
    body::{self, ErrorBody},
};
use reqwest::header::HeaderMap;
use serde_json::Value;

/// What a reply says went wrong, before anyone decides whom to blame.
pub struct Fault {
    /// Status supplied by the error payload, before inference or fallback.
    pub named: Option<u16>,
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
        body::whole(vendor, status, headers, raw, value).map(Self::from)
    }
}

impl From<body::Verdict> for Fault {
    fn from(found: body::Verdict) -> Self {
        Self {
            named: found.named,
            status: found.status,
            refusal: found.refusal,
        }
    }
}

fn summary(error: ErrorBody) -> Fault {
    Fault {
        named: error.named,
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
    let (wire, value) = super::wire::parse(data);
    Fault::event(vendor, event, wire.as_bytes(), &value, false)
}

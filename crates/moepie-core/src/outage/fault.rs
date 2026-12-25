use super::{
    Vendor,
    body::{ErrorBody, parse},
};
use reqwest::header::HeaderMap;

/// What a reply says went wrong, before anyone decides whom to blame.
pub struct Fault {
    pub status: u16,
    pub refusal: Option<String>,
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

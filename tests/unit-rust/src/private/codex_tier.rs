use super::*;
use crate::codex::{dispatch::Attempt, host::Refresh};

#[test]
fn failed_refresh_has_no_wire_tier_even_with_a_tier_in_the_body() {
    let url = reqwest::Url::parse("http://127.0.0.1:1/").unwrap();
    let body = br#"{"speed":"fast"}"#;
    assert_eq!(wire(Protocol::Messages, body), "fast");
    let backend = Backend::Account(Attempt::Refresh(url, Refresh::Revoked));
    assert_eq!(sent(&backend, Protocol::Messages, body), "");
}

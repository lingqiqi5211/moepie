use moepie_core::accounts::antigravity::{Auth, Token, Track, decode_keychain};
use moepie_core::clock::Timestamp;
use serde_json::Value;

#[cfg(unix)]
#[path = "antigravity/host.rs"]
mod host;
#[path = "antigravity/switch.rs"]
mod switch;
#[path = "antigravity/timeline.rs"]
mod timeline;

const PAYLOAD: &str = r#"{"token":{"access_token":"access-fixture","refresh_token":"refresh-fixture","expiry":"2030-01-01T07:30:00+05:30","fixture":7},"auth_method":"consumer","unified":true,"id_token_email":"Seat@example.invalid","tier_display_name":"Fixture plan","desktopField":true}"#;

#[test]
fn cli_payload_round_trips_and_expiry_is_milliseconds() {
    let token = Token::parse(PAYLOAD).unwrap();
    assert_eq!(token.raw(), PAYLOAD);
    assert_eq!(token.user(), "Seat@example.invalid");
    assert_eq!(token.track(), Track::Unified);
    assert_eq!(token.plan(), "Fixture plan");
    assert_eq!(token.auth().expiry_ms, 1_893_463_200_000);
    assert!(token.live_at("2030-01-01T01:59:59Z".parse().unwrap()));
    assert!(!token.live_at("2030-01-01T02:00:00Z".parse().unwrap()));
    let forced: Value = serde_json::from_str(&token.force_refresh().unwrap()).unwrap();
    assert_eq!(forced["token"]["expiry"], "2000-01-01T00:00:00Z");
    let mut expected: Value = serde_json::from_str(PAYLOAD).unwrap();
    expected["token"]["expiry"] = forced["token"]["expiry"].clone();
    assert_eq!(forced, expected);
}

#[test]
fn legacy_observation_ignores_time_remaining_but_detects_credential_changes() {
    let mut grant = Auth {
        access_token: "legacy-access-fixture".to_owned(),
        refresh_token: "legacy-refresh-fixture".to_owned(),
        expiry_ms: 1_893_463_200_123,
        ..Default::default()
    };
    let at = |grant: &Auth, time: &str| {
        grant
            .as_token("seat@example.invalid", "", time.parse().unwrap())
            .unwrap()
    };
    let early = at(&grant, "2030-01-01T01:45:00Z");
    let late = at(&grant, "2030-01-01T01:59:00Z");
    let expired = at(&grant, "2030-01-01T02:01:00Z");
    assert_ne!(early.raw(), late.raw());
    let observed = early.observed().unwrap();
    assert!(observed == late.observed().unwrap());
    assert!(observed == expired.observed().unwrap());
    grant.access_token.push('2');
    let newer = at(&grant, "2030-01-01T01:59:00Z");
    assert!(observed != newer.observed().unwrap());
}

#[test]
fn old_auth_is_readable_even_without_a_unified_sidecar() {
    let auth: Auth = serde_json::from_str(
        r#"{"access_token":"fixture","refresh_token":"refresh","expiry_date":1893463200000,"client":"unified","project":"fixture-project"}"#,
    ).unwrap();
    assert_eq!(auth.track().unwrap(), Track::Unified);
    let at: Timestamp = "2030-01-01T01:59:00Z".parse().unwrap();
    let token = auth
        .as_token("local@example.invalid", "Fixture", at)
        .unwrap();
    assert!(token.live_at(at));
    assert_eq!(token.user(), "local@example.invalid");
    assert_eq!(token.track(), Track::Unified);
    assert_eq!(token.auth().expiry_ms, auth.expiry_ms);
}

#[test]
fn native_unified_record_can_identify_its_seat_via_id_token() {
    let bare = r#"{"token":{"refresh_token":"fixture"},"unified":true,"id_token":"a.eyJlbWFpbCI6InNlYXRAZXhhbXBsZS5pbnZhbGlkIn0.b"}"#;
    let parsed = Token::parse(bare).unwrap();
    assert_eq!(parsed.user(), "seat@example.invalid");
    assert!(
        Token::parse(&bare.replace("eyJlbWFpbCI6InNlYXRAZXhhbXBsZS5pbnZhbGlkIn0", "invalid"))
            .is_err()
    );
}

#[test]
fn go_keyring_encodings_keep_the_original_payload_bytes() {
    const RAW: &str = "{\"fixture\":true}";
    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }
    let encoded = "go-keyring-base64:eyJmaXh0dXJlIjp0cnVlfQ==";
    for text in [
        encoded.to_owned(),
        hex(encoded.as_bytes()),
        format!("go-keyring-encoded:{}", hex(RAW.as_bytes())),
    ] {
        assert_eq!(decode_keychain(text.as_bytes()).unwrap(), RAW);
    }
    assert!(decode_keychain(b"go-keyring-base64:invalid!").is_err());
}

use super::*;

#[test]
fn plugin_advice_distinguishes_model_and_identity_failures_before_classification() {
    let unauthorized = br#"{"error":{"message":"invalid_api_key"}}"#;
    let unavailable =
        br#"{"error":{"message":"The model does not exist or you do not have access to it."}}"#;
    let shape = Advice {
        shape_refused: true,
        ..Default::default()
    };
    let kept = Advice {
        sign_in: Some(SignIn::Kept),
        ..Default::default()
    };
    let expired = Advice {
        sign_in: Some(SignIn::Expired),
        ..Default::default()
    };
    for (status, body, advice, reason) in [
        (400, b"fixture".as_slice(), shape, Reason::Shape),
        (422, b"fixture".as_slice(), shape, Reason::Shape),
        (401, unauthorized.as_slice(), kept, Reason::Other),
        (
            401,
            unavailable.as_slice(),
            Advice::default(),
            Reason::Unserved,
        ),
        (
            401,
            unauthorized.as_slice(),
            Advice::default(),
            Reason::Auth,
        ),
        (401, unavailable.as_slice(), expired, Reason::Auth),
        (403, b"declined".as_slice(), expired, Reason::Auth),
        (502, b"declined".as_slice(), expired, Reason::Auth),
    ] {
        let mut failure = Failure::new(crate::failure(
            StatusCode::from_u16(status).unwrap(),
            "fixture",
            Protocol::Chat,
        ));
        failure.body = Bytes::from_static(body);
        failure.apply_plugin_advice(advice, status);
        assert_eq!(failure.status, status);
        assert_eq!(failure.reason, reason, "status {status}");
        assert!(failure.plugin_decided && failure.retryable);
        assert!(failure.delay.is_none() && !failure.rested);
    }
    let mut other = Failure::new(crate::failure(
        StatusCode::BAD_GATEWAY,
        "fixture",
        Protocol::Chat,
    ));
    other.apply_plugin_advice(shape, 502);
    assert!(!other.plugin_decided);
}

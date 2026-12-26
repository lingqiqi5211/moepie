use super::*;

#[tokio::test]
async fn outgoing_codex_headers_keep_their_own_message() {
    for name in [
        "x-codex-primary-used-percent",
        "x-codex-promo-message",
        "x-other",
    ] {
        let response = axum::http::Response::builder()
            .status(429)
            .header(RETRY_AFTER, "600")
            .header(name, "100")
            .body(Body::from(r#"{"error":{"message":"quota exhausted"}}"#))
            .unwrap();
        let response = finish(response, Protocol::Responses, Timestamp::UNIX_EPOCH).await;
        assert_eq!(response.headers()[name], "100");
        assert_eq!(response.headers()["x-should-retry"], "false");
        let promo = response
            .headers()
            .get("x-codex-promo-message")
            .map(|s| s.to_str().unwrap());
        let expected = match name {
            "x-codex-primary-used-percent" => None,
            "x-codex-promo-message" => Some("100"),
            _ => Some("quota exhausted"),
        };
        assert_eq!(promo, expected);
    }
}

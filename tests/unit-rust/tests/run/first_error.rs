//! First response, before any continuation. The translated request asks
//! for SSE even when the downstream client is collecting one JSON reply.
use super::*;

const JSON_ERROR: Step = (200, r#"{"error":{"message":"rejected b1 Bearer private"}}"#);
const NEXT: Step = (
    200,
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"next\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
);

#[tokio::test]
async fn translated_json_error_is_never_repeated() {
    for stream in [false, true] {
        let r = Rig::new(&[JSON_ERROR, NEXT]).await;
        let body = json!({"model":"b/m","input":"hi","stream":stream});
        let reply = r.post("/v1/responses", body).await;
        assert_eq!(r.keys(), ["b1"]);
        assert_eq!(reply.status(), 502);
        let error = reply.json::<Value>().await.unwrap();
        assert_eq!(
            error["error"]["message"],
            "rejected [redacted] Bearer [redacted]"
        );
    }
}

#[tokio::test]
async fn translated_json_status_does_not_retry() {
    for stream in [false, true] {
        let first = (
            200,
            r#"{"error":{"status":503,"message":"service unavailable"}}"#,
        );
        let r = Rig::new(&[first, NEXT]).await;
        let body = json!({"model":"b/m","input":"hi","stream":stream});
        let reply = passing::wait_for(&r, r.post("/v1/responses", body), &[(1, 1)]).await;
        assert_eq!(r.keys(), ["b1"]);
        assert_eq!(reply.status(), 503);
    }
}

#[tokio::test]
async fn translated_json_error_hands_off_to_a_streaming_lane() {
    let r = Rig::new(&[JSON_ERROR, NEXT]).await;
    let body = json!({"model":"group/fit","input":"hi","stream":true});
    let reply = r.post("/v1/responses", body).await;
    assert_eq!(reply.status(), 200);
    let text = reply.text().await.unwrap();
    assert!(
        text.contains("response.completed") && text.contains("next"),
        "{text}"
    );
    assert!(!text.contains("rejected"));
    assert_eq!(r.keys(), ["b1", "a1"]);
}

#[tokio::test]
async fn translated_whole_failures_do_not_blame_the_prompt() {
    let r = Rig::new(&[OK, JSON_ERROR, JSON_ERROR, NEXT]).await;
    assert_eq!(r.post(CHAT, request("a/m")).await.status(), 200);
    let body = json!({"model":"team","input":"hi","stream":true});
    let reply = r.post("/v1/responses", body).await;
    assert_eq!(reply.status(), 200);
    assert!(reply.text().await.unwrap().contains("response.completed"));
    assert_eq!(r.keys(), ["a1", "a1", "a2", "b1"]);
    assert!(r.resting(0) && r.resting(1));
}

#[tokio::test]
async fn translated_temporary_http_and_sse_errors_still_retry() {
    for first in [
        (502, "temporary failure"),
        (200, "data: {\"error\":\"temporary failure\"}\n\n"),
    ] {
        let r = Rig::new(&[first, NEXT]).await;
        let body = json!({"model":"b/m","input":"hi","stream":true});
        let reply = passing::wait_for(&r, r.post("/v1/responses", body), &[(1, 1)]).await;
        let text = reply.text().await.unwrap();
        assert_eq!(r.keys(), ["b1", "b1"]);
        assert!(
            text.contains("response.completed") && text.contains("next"),
            "{text}"
        );
    }
}

#[tokio::test]
async fn temporary_error_in_http_200_ignores_http_retry_delay() {
    for first in [
        r#"{"error":{"message":"ignored wait seconds"}}"#,
        "data: {\"error\":\"ignored wait millis\"}\n\n",
    ] {
        let r = Rig::new(&[(200, first), OK]).await;
        let reply = passing::delayed(&r, request("b/m"), &[(1, 1)]).await;
        assert_eq!(r.keys(), ["b1", "b1"]);
        assert_eq!(reply.status(), 200);
        assert!(!reply.headers().contains_key("retry-after"));
    }
}

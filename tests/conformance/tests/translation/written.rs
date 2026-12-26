//! A declaration alone must not stall Chat. A held Responses suffix must
//! precede the failure and must not share its sequence number.
use super::*;

pub(super) async fn exercise(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let body = r#"{"model":"resp/m","input":"hi","stream":true,"tools":[{"type":"function","name":"run"}]}"#;
    // The provider leaves no numbering gap in which to fit a replayed suffix.
    let head = R_HEAD
        .replace("先到🪶", "first<tool")
        .replace(r#""sequence_number":3"#, r#""sequence_number":1"#);
    let (wire, tx) = stream();
    tx.try_send(Ok(head)).unwrap();
    drop(tx);
    let (_, r) = up.exchange(g.post(RESPONSES, body), wire).await;
    assert_eq!(r.status(), 200);
    let raw = r.text().await.unwrap();
    let events: Vec<Value> = raw
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(events.len(), 4, "{raw}");
    assert_eq!(events[1]["delta"], "first");
    assert_eq!(events[2]["delta"], "<tool");
    assert_eq!(events[3]["type"], "response.failed");
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event["sequence_number"], index, "{raw}");
    }
    up.assert_idle();
    cases.record("Responses pending text has its own number before failure".into());

    let body = r#"{"model":"chat/m","messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"run"}}]}"#;
    let (mut wire, tx) = stream();
    wire.headers_mut()
        .insert("content-type", "application/json".parse().unwrap());
    let head = format!(
        r#"{{"choices":[{{"message":{{"content":"{}"#,
        "x".repeat(70_000)
    );
    let tail = r#""}}]}"#;
    tx.try_send(Ok(head.clone())).unwrap();
    let r = timeout(Duration::from_secs(4), async {
        let (_, mut r) = up.exchange(g.post(CHAT, body), wire).await;
        let mut prefix = Vec::new();
        while prefix.len() < head.len() {
            prefix.extend(r.chunk().await.unwrap().expect("Chat prefix"));
        }
        assert!(prefix == head.as_bytes());
        r
    })
    .await
    .expect("ordinary Chat bytes waited for a tool scan");
    tx.send(Ok(tail.to_owned())).await.unwrap();
    drop(tx);
    assert_eq!(r.text().await.unwrap(), tail);
    cases.record("Chat with tools streams a large ordinary JSON answer".into());
}

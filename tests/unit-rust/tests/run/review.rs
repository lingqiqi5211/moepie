use super::*;

#[tokio::test]
async fn first_event_error_is_not_a_success() {
    let miss = (
        200,
        "data: {\"error\":{\"code\":\"model_not_found\",\"message\":\"model not found\"}}\n\n",
    );
    let mut body = request("a/m");
    body["stream"] = true.into();
    let r = Rig::configured(&[miss, OK], |p| p[0].name = "logins".into(), false).await;
    let reply = r.post(CHAT, body.clone()).await.text().await.unwrap();
    assert_eq!(r.keys(), ["a1", "a2"], "{reply}");
    let busy = (
        200,
        "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n",
    );
    let r = Rig::configured(&[busy], |p| p[1].options.patience_seconds = -1, false).await;
    body["model"] = "b/m".into();
    let reply = r.post(CHAT, body).await;
    assert!(
        reply.status().is_server_error(),
        "{}",
        reply.text().await.unwrap()
    );
    assert!(reply.headers().contains_key("retry-after"));
}

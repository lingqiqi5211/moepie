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

async fn scoped(r: &mut Rig, group: &str) {
    use moepie_core::access::{FILE_NAME, KeyStore, NewKey};
    let keys = KeyStore::create(&r.home.path(FILE_NAME)).unwrap();
    let k = keys.add("limited", NewKey::Generated).unwrap();
    let mut who = keys.check(k.secret(), SystemClock.now()).unwrap();
    who.models = vec![format!("group/{group}")];
    let (url, task) = listen(moepie_gateway::routes(
        r.gateway.authenticated(Arc::new(who)),
    ))
    .await;
    r.url = url;
    r.tasks.push(task);
}
#[tokio::test]
async fn scoped_classifier_is_charged_to_the_caller() {
    let choice = (
        200,
        r#"{"id":"choice","model":"n","choices":[{"index":0,"message":{"role":"assistant","content":"1"},"finish_reason":"stop"}],"usage":{"prompt_tokens":7,"completion_tokens":1}}"#,
    );
    let mut r = Rig::configured(&[choice, OK], |_| {}, true).await;
    scoped(&mut r, "class").await;
    let reply = r.post(CHAT, request("class")).await;
    assert_eq!(r.keys(), ["a1", "b1"], "{}", reply.text().await.unwrap());
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let a = db.request(1).unwrap().unwrap().record;
    let b = db.request(2).unwrap().unwrap().record;
    assert!(!a.caller_key_id.is_empty());
    assert_eq!(a.caller_key_id, b.caller_key_id);
    assert_eq!((a.input, b.input), (7, 8));
    db.close().unwrap();
}

#[tokio::test]
async fn caller_session_and_subagent_are_separate() {
    use moepie_gateway::trace::{Origin, Reader};
    let r = Rig::configured(&[OK], |_| {}, true).await;
    let reply = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .header("x-magpie-session", "header-session")
        .header("x-claude-code-agent-id", "worker")
        .json(&request("team"))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let a = db.request(1).unwrap().unwrap().record;
    assert_eq!(
        (&*a.session, &*a.agent, &*a.subagent),
        ("header-session", "api", "worker")
    );
    db.close().unwrap();
    let latest = r
        .gateway
        .trace()
        .latest(
            Reader {
                origin: Origin::Local,
                who: None,
            },
            "header-session",
            0,
            Duration::ZERO,
        )
        .await
        .unwrap();
    assert_eq!(latest.route.unwrap().asked, "team");
}

#[tokio::test]
async fn last_resort_requires_an_outage_and_keeps_its_cause() {
    for (first, next, status, keys) in [
        (PROMPT, OK, 400, vec!["b1"]),
        ((401, "bad key"), OK, 401, vec!["b1"]),
        (QUOTA, (401, "bad key"), 429, vec!["b1", "a1", "a2"]),
        (QUOTA, (400, "prompt is too long"), 400, vec!["b1", "a1"]),
        ((503, "upstream down"), OK, 200, vec!["b1", "a1"]),
    ] {
        let r = Rig::configured(
            &[first, next, next],
            |p| p[0].options.patience_seconds = -1,
            false,
        )
        .await;
        let mut body = request("room");
        body["messages"][0]["content"] = "x".repeat(8192).into();
        let reply = r.post(CHAT, body).await;
        assert_eq!(r.keys(), keys, "{first:?}");
        assert_eq!(reply.status(), status, "{}", reply.text().await.unwrap());
        if status == 429 {
            assert!(reply.text().await.unwrap().contains("quota exceeded"));
        }
    }
}

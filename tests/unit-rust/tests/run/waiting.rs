use super::*;

async fn comment(response: &mut reqwest::Response) {
    assert_eq!(response.chunk().await.unwrap().unwrap(), ": keepalive\n");
}

#[tokio::test]
async fn queued_stream_keeps_alive_then_uses_the_released_lane() {
    queued("b/m", &[(0, ""), OK], &["b1"]).await;
}

#[tokio::test]
async fn queued_fallback_names_the_waiting_member() {
    // This group has no third member that could jump ahead of a busy b.
    queued("keep", &[(0, ""), PROMPT, OK], &["b1", "a1"]).await;
}

async fn queued(model: &str, steps: &[Step], before: &[&str]) {
    let r = Rig::configured(
        steps,
        |p| {
            p[0].keys.truncate(1);
            p[1].routing.insert(
                "maxConcurrency".into(),
                serde_json::value::to_raw_value(&1).unwrap(),
            );
        },
        false,
    )
    .await;
    let mut input = request("b/m");
    input["stream"] = true.into();
    let mut first = r.post(CHAT, input.clone()).await;
    assert!(String::from_utf8_lossy(&first.chunk().await.unwrap().unwrap()).contains("hello"));
    let _clock = frozen();
    input["model"] = model.into();
    let post = r.client.post(format!("{}{CHAT}", r.url)).json(&input);
    let task = tokio::spawn(async move { post.send().await.unwrap() });
    patience::until(|| {
        r.gateway
            .admission()
            .lanes()
            .values()
            .any(|l| l.waiting == 1)
    })
    .await;
    tokio::time::advance(Duration::from_millis(2999)).await;
    assert!(!task.is_finished());
    tokio::time::advance(Duration::from_millis(3)).await;
    let mut reply = task.await.unwrap();
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.headers()["x-magpie-provider"], "b");
    assert_eq!(reply.headers()["x-magpie-model"], "b/m");
    comment(&mut reply).await;
    tokio::time::advance(Duration::from_millis(5002)).await;
    comment(&mut reply).await;
    assert_eq!(r.keys(), before);
    drop(first);
    let text = reply.text().await.unwrap();
    assert!(text.contains("ok"), "{text}");
    assert_eq!(r.keys(), [before, &["b1"]].concat());
}

async fn delayed(status: u16) -> (Rig, tokio::sync::oneshot::Sender<()>) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let rx = Arc::new(Mutex::new(Some(rx)));
    let (started, mut ready) = tokio::sync::mpsc::unbounded_channel();
    let (url, server) = listen(Router::new().fallback(move || {
        let gate = rx.lock().unwrap().take().unwrap();
        started.send(()).unwrap();
        async move {
            let _ = gate.await;
            reply((status, "quota exceeded"))
        }
    }))
    .await;
    let mut r = Rig::configured(
        &[OK],
        |p| {
            p[0].endpoints.chat = Some(format!("{url}/v1"));
            p[0].keys.truncate(1);
        },
        false,
    )
    .await;
    r.tasks.push(server);
    let (gate, go) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        ready.recv().await.unwrap();
        let _ = go.await;
        let _ = tx.send(());
    });
    (r, gate)
}

#[tokio::test]
async fn comment_before_headers_allows_switching_and_short_quota_stays_http() {
    for switch in [false, true] {
        let (r, release) = delayed(429).await;
        let _clock = frozen();
        let mut input = request(if switch { "team" } else { "a/m" });
        input["stream"] = true.into();
        let post = r.client.post(format!("{}{CHAT}", r.url)).json(&input);
        let task = tokio::spawn(async move { post.send().await.unwrap() });
        patience::until(|| r.gateway.admission().lanes().values().any(|l| l.busy == 1)).await;
        tokio::time::advance(Duration::from_millis(if switch { 3002 } else { 2900 })).await;
        if switch {
            let mut reply = task.await.unwrap();
            assert_eq!(reply.status(), 200);
            assert_eq!(reply.headers()["x-magpie-provider"], "a");
            assert_eq!(reply.headers()["x-magpie-model"], "a/m");
            comment(&mut reply).await;
            release.send(()).unwrap();
            let text = reply.text().await.unwrap();
            assert!(text.contains("ok"), "{text}");
            assert_eq!(r.keys(), ["b1"]);
        } else {
            release.send(()).unwrap();
            let reply = task.await.unwrap();
            assert_eq!(reply.status(), 429);
            assert!(reply.headers().contains_key("retry-after"));
            assert!(r.keys().is_empty());
        }
    }
}

#[tokio::test]
async fn gemini_and_whole_requests_keep_the_status_until_headers_arrive() {
    for (path, input) in [
        (CHAT, request("a/m")),
        (
            "/v1beta/models/a/m:streamGenerateContent?alt=sse",
            json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}),
        ),
    ] {
        let (r, release) = delayed(429).await;
        let _clock = frozen();
        let post = r.client.post(format!("{}{path}", r.url)).json(&input);
        let task = tokio::spawn(async move { post.send().await.unwrap() });
        patience::until(|| r.gateway.admission().lanes().values().any(|l| l.busy == 1)).await;
        tokio::time::advance(Duration::from_secs(9)).await;
        release.send(()).unwrap();
        let reply = task.await.unwrap();
        assert_eq!(reply.status(), 429, "{path}");
        assert!(!reply.text().await.unwrap().contains(": keepalive"));
    }
}

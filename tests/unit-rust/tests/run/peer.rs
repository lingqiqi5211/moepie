use super::*;
const TRAIL: &str = "x-moepie-trail";
async fn peer(step: Step) -> (Rig, Arc<Mutex<Vec<HeaderMap>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let found = seen.clone();
    let (base, task) = listen(Router::new().fallback(move |h: HeaderMap| {
        found.lock().unwrap().push(h);
        async move { reply(step) }
    }))
    .await;
    let mut rig = Rig::configured(
        &[OK],
        |p| {
            p[0].preset = Some("remote-magpie".into());
            p[0].endpoints.chat = Some(format!("{base}/v1"));
            p[0].endpoints.anthropic = Some(base);
            for provider in p {
                provider.headers.insert(TRAIL.into(), "spoofed".into());
            }
        },
        false,
    )
    .await;
    rig.tasks.push(task);
    (rig, seen)
}
async fn send(r: &Rig, trail: &str, model: &str) -> reqwest::Response {
    r.client
        .post(format!("{}{CHAT}", r.url))
        .header(TRAIL, trail)
        .header("x-magpie-via", "same-name")
        .json(&request(model))
        .send()
        .await
        .unwrap()
}
#[tokio::test]
async fn only_peers_get_the_trail_and_return_to_the_sender_stops_before_routing() {
    let (r, seen) = peer(OK).await;
    let reply = send(&r, "first,second", "a/m").await;
    assert_eq!(reply.status(), 200);
    assert!(!reply.headers().contains_key(TRAIL));
    let h = seen.lock().unwrap()[0].clone();
    let chain = h[TRAIL].to_str().unwrap();
    assert!(chain.starts_with("first,second,"));
    assert_eq!(chain.split(',').next_back().unwrap().len(), 32);
    assert_eq!(h["x-magpie-response-model"], "vendor");
    assert_eq!(h["authorization"], "Bearer a1");
    assert_eq!(h["x-api-key"], "a1");
    assert_eq!(send(&r, chain, "group/team").await.status(), 508);
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(!r.resting(0));
    assert_eq!(send(&r, "first", "b/m").await.status(), 200);
    assert_eq!(r.keys(), ["b1"]);
    let (other, other_seen) = peer(OK).await;
    assert_eq!(send(&other, chain, "a/m").await.status(), 200);
    assert!(
        other_seen.lock().unwrap()[0][TRAIL]
            .to_str()
            .unwrap()
            .starts_with(&format!("{chain},"))
    );
}
#[tokio::test]
async fn loop_response_skips_cooldown_and_all_alternatives() {
    let (r, seen) = peer((508, "do not reveal peer internals")).await;
    let res = r.post(CHAT, request("group/team")).await;
    assert_eq!(res.status(), 508);
    let text = res.text().await.unwrap();
    assert!(text.contains("gateway forwarding loop") && !text.contains("internals"));
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(r.keys().is_empty() && !r.resting(0));
    assert_eq!(cases::route(&r).tries.len(), 1);
    let res = r.post("/v1/messages/count_tokens", request("a/m")).await;
    assert_eq!(res.status(), 508);
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert!(seen.lock().unwrap()[1].contains_key(TRAIL));
}
#[tokio::test]
async fn malformed_trails_and_hop_bound_are_checked_before_forwarding() {
    let (r, seen) = peer(OK).await;
    for trail in ["", "x,,y", "has space", &"a".repeat(65)] {
        assert_eq!(send(&r, trail, "a/m").await.status(), 403);
    }
    let duplicate = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .header(TRAIL, "first")
        .header(TRAIL, "second")
        .json(&request("a/m"))
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), 403);
    let chain = vec!["id"; 32].join(",");
    assert_eq!(
        send(&r, &format!("{chain},extra"), "b/m").await.status(),
        508
    );
    let count = r
        .client
        .post(format!("{}/v1/messages/count_tokens", r.url))
        .header(TRAIL, &chain)
        .json(&request("a/m"))
        .send()
        .await
        .unwrap();
    assert_eq!(count.status(), 508);
    assert_eq!(send(&r, &chain, "a/m").await.status(), 508);
    assert!(seen.lock().unwrap().is_empty());
    assert_eq!(send(&r, &chain, "b/m").await.status(), 200);
    let relay = r
        .gateway
        .with_caller("codex", &["foo".into()], HeaderMap::new());
    let (url, t) = listen(moepie_gateway::routes(relay)).await;
    let reply = r
        .client
        .post(format!("{url}{CHAT}"))
        .json(&request("a/m"))
        .send()
        .await
        .unwrap();
    t.abort();
    assert_eq!(reply.status(), 200);
    let h = seen.lock().unwrap()[0].clone();
    assert!(h[TRAIL].to_str().unwrap().starts_with("foo,"));
    assert_eq!(h["x-magpie-agent"], "codex");
}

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
    let body = res.json::<Value>().await.unwrap();
    assert_eq!(body["type"], "error");
    assert_eq!(body["error"]["message"], "gateway forwarding loop");
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert!(seen.lock().unwrap()[1].contains_key(TRAIL));
}
#[tokio::test]
async fn only_peers_decline_same_origin_redirects() {
    for remote in [false, true] {
        let paths = Arc::new(Mutex::new(Vec::new()));
        let seen = paths.clone();
        let (base, task) = listen(Router::new().fallback(move |uri: Uri| {
            seen.lock().unwrap().push(uri.path().to_owned());
            async move {
                if uri.path() == "/next" {
                    return reply(OK);
                }
                Response::builder()
                    .status(307)
                    .header("location", "/next")
                    .body(Body::empty())
                    .unwrap()
            }
        }))
        .await;
        let mut r = Rig::configured(
            &[OK],
            |p| {
                if remote {
                    p[0].preset = Some("remote-magpie".into());
                }
                p[0].keys.truncate(1);
                p[0].endpoints.chat = Some(format!("{base}/v1"));
            },
            false,
        )
        .await;
        r.tasks.push(task);
        let response = r.post(CHAT, request("group/keep")).await;
        assert_eq!(response.status(), 200);
        let paths = paths.lock().unwrap();
        if remote {
            assert_eq!(*paths, [CHAT]);
            assert_eq!(r.keys(), ["b1"]);
        } else {
            assert_eq!(*paths, [CHAT, "/next"]);
            assert!(r.keys().is_empty());
        }
    }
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
    // Oversized incoming trails are rejected as malformed by Caller::take.
    assert_eq!(
        send(&r, &format!("{chain},extra"), "b/m").await.status(),
        403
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
    let reply = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .header("user-agent", "magpie/0.1.17")
        .header("x-magpie-agent", "codex")
        .header("x-magpie-via", "workstation")
        .header(TRAIL, "foo")
        .json(&request("a/m"))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    let h = seen.lock().unwrap()[0].clone();
    assert!(h[TRAIL].to_str().unwrap().starts_with("foo,"));
    assert_eq!(h["x-magpie-agent"], "codex");
    assert_eq!(h["x-magpie-via"], "workstation");
}

#[tokio::test]
async fn guarded_trail_appends_once_and_rejects_the_listener_in_each_protocol() {
    let (r, seen) = peer(OK).await;
    assert_eq!(r.post(CHAT, request("a/m")).await.status(), 200);
    let first = seen.lock().unwrap()[0].clone();
    let id = first[TRAIL].to_str().unwrap();
    assert_eq!(id.len(), 32);
    assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
    let hops = (1..=31)
        .map(|i| format!("hop-{i}"))
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(send(&r, &hops, "a/m").await.status(), 200);
    let full = format!("{hops},{id}");
    assert_eq!(seen.lock().unwrap()[1][TRAIL], full);
    assert_eq!(send(&r, &format!("{hops},last"), "a/m").await.status(), 508);
    for (path, body) in [
        (CHAT, request("team")),
        (
            "/v1/messages",
            json!({"model":"team","max_tokens":8,"messages":[{"role":"user","content":"hi"}]}),
        ),
        ("/v1/responses", json!({"model":"team","input":"hi"})),
        (
            "/v1beta/models/team:generateContent",
            json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}),
        ),
    ] {
        let reply = r
            .client
            .post(format!("{}{path}", r.url))
            .header(TRAIL, format!("before,{id},after"))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 508, "{path}");
        let v = reply.json::<Value>().await.unwrap();
        assert_eq!(v["error"]["message"], "gateway forwarding loop", "{v}");
        if path.starts_with("/v1beta/") {
            assert_eq!(v["error"]["code"], 508);
            assert_eq!(v["error"]["status"], "UNKNOWN");
        } else {
            assert_eq!(v["error"]["type"], "api_error");
            assert_eq!(v["type"] == "error", path == "/v1/messages");
        }
    }
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert!(r.keys().is_empty());
    assert_eq!(r.post(CHAT, request("b/m")).await.status(), 200);
    assert_eq!(r.keys(), ["b1"]);
}

#[tokio::test]
async fn guarded_socket_reuses_the_incoming_trail_for_each_turn() {
    use futures_util::SinkExt;
    use tokio_tungstenite::{
        connect_async,
        tungstenite::{Message, client::IntoClientRequest},
    };
    let (r, seen) = peer(OK).await;
    let url = format!("{}/v1/responses", r.url.replace("http:", "ws:"));
    let mut req = url.into_client_request().unwrap();
    req.headers_mut()
        .insert(TRAIL, "first,second".parse().unwrap());
    let (mut socket, _) = connect_async(req).await.unwrap();
    for turn in ["one", "two"] {
        let q = json!({"type":"response.create","model":"a/m","input":turn,"stream":true,"store":false});
        socket.send(Message::text(q.to_string())).await.unwrap();
        let mut ended = false;
        for _ in 0..32 {
            let event = tokio::time::timeout(Duration::from_secs(5), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let v: Value = serde_json::from_str(event.to_text().unwrap()).unwrap();
            assert_ne!(v["type"], "error", "{v}");
            if v["type"] == "response.completed" {
                ended = true;
                break;
            }
        }
        assert!(ended);
    }
    socket.close(None).await.unwrap();
    let got = seen.lock().unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0][TRAIL], got[1][TRAIL]);
    let hops: Vec<_> = got[0][TRAIL].to_str().unwrap().split(',').collect();
    assert_eq!(hops.len(), 3);
    assert_eq!(hops[..2], ["first", "second"]);
    assert_eq!(hops[2].len(), 32);
}

const PREFIX: Step = (
    200,
    concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_a\",\"model\":\"actual-first\",\"usage\":{\"input_tokens\":5}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n"
    ),
);
const SUFFIX: Step = (
    200,
    concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_b\",\"model\":\"actual-second\",\"usage\":{\"input_tokens\":7}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello world\"}}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":4}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    ),
);

#[tokio::test]
async fn resumed_peer_keeps_the_first_vendor_model_and_the_same_hops() {
    let name = "claude-sonnet-4-5";
    for (style, expected) in [
        ("member", "a/claude-sonnet-4-5"),
        ("vendor", "actual-first"),
    ] {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let found = seen.clone();
        let (base, task) = listen(Router::new().fallback(move |headers: HeaderMap| {
            let mut requests = found.lock().unwrap();
            requests.push(headers);
            let step = if requests.len() == 1 { PREFIX } else { SUFFIX };
            async move { reply(step) }
        }))
        .await;
        let mut r = Rig::configured(
            &[],
            |p| {
                p[0].models.push(name.into());
                p[0].preset = Some("remote-magpie".into());
                p[0].endpoints.chat = Some(format!("{base}/v1"));
                p[0].endpoints.anthropic = Some(base);
            },
            true,
        )
        .await;
        r.tasks.push(task);
        let clock = frozen();
        let post = r
            .client
            .post(format!("{}/v1/responses", r.url))
            .header(TRAIL, "before")
            .header("x-magpie-response-model", style)
            .json(&json!({"model":name,"input":"go","stream":true,"max_output_tokens":4096}));
        let send = tokio::spawn(async move {
            let res = post.send().await.unwrap();
            assert_eq!(res.status(), 200);
            assert_eq!(res.headers()["x-magpie-provider"], "a");
            assert_eq!(res.headers()["x-magpie-model"], "a/claude-sonnet-4-5");
            res.text().await.unwrap()
        });
        patience::until(|| {
            send.is_finished()
                || (seen.lock().unwrap().len() == 1
                    && r.gateway.admission().lanes().values().all(|l| l.busy == 0))
        })
        .await;
        tokio::time::advance(Duration::from_millis(1002)).await;
        let text = send.await.unwrap();
        drop(clock);
        let events: Vec<Value> = text
            .lines()
            .filter_map(|s| s.strip_prefix("data: "))
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        let last = events.last().unwrap();
        assert_eq!(last["type"], "response.completed", "{text}");
        assert_eq!(events[0]["response"]["model"], expected);
        assert_eq!(last["response"]["model"], expected);
        {
            let got = seen.lock().unwrap();
            assert_eq!(got.len(), 2);
            assert_eq!(got[0][TRAIL], got[1][TRAIL]);
            assert_eq!(got[0][TRAIL].to_str().unwrap().split(',').count(), 2);
            for h in got.iter() {
                assert!(h[TRAIL].to_str().unwrap().starts_with("before,"));
                assert_eq!(h["x-magpie-response-model"], "vendor");
            }
        }
        assert_eq!(cases::route(&r).result.served, "actual-first");
        r.gateway.services().shutdown().await.unwrap();
        let db = SqliteLedger::open(r.home.home()).unwrap();
        let row = db.request(1).unwrap().unwrap().record;
        assert_eq!(row.served, "actual-first");
        assert_eq!((row.input, row.tries), (12, 2));
        assert!(db.request(2).unwrap().is_none());
        db.close().unwrap();
    }
}

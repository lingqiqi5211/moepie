use super::*;
use futures_util::SinkExt;
use moepie_core::{
    access::{Edit, FILE_NAME, Issue, KeyStore, NewKey},
    clock::Timestamp,
};
use rusqlite::Connection;
use tokio_tungstenite::{connect_async, tungstenite::Message};

async fn limited(steps: &[Step], issuer: bool) -> Rig {
    let mut r = Rig::configured(steps, |_| {}, true).await;
    let model = Edit::Models(vec!["b/m".into()]);
    if issuer {
        let (keys, parent) = r.credential([
            model,
            Edit::Rename("private-parent".into()),
            Edit::Issues(true),
            credentials::tokens(1),
        ]);
        let now = r.gateway.services().clock.now();
        let by = keys.check(parent.secret(), now).unwrap();
        let key = keys
            .issue(
                Some(&by),
                Issue {
                    ttl: Duration::from_secs(3600),
                    ..Default::default()
                },
                now,
            )
            .unwrap();
        let who = r.use_key(keys, &key).await;
        assert_eq!(who.issuer.as_ref().unwrap().key_id, parent.key.id);
    } else {
        r.restricted([model, credentials::tokens(1)]).await;
    }
    r
}

async fn post(r: &Rig) -> reqwest::Response {
    r.client
        .post(format!("{}{CHAT}", r.url))
        .json(&request("b/m"))
        .send()
        .await
        .unwrap()
}

async fn consume_limit(r: &Rig) {
    let reply = post(r).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(
        reply.json::<Value>().await.unwrap()["usage"]["prompt_tokens"],
        8
    );
}

#[tokio::test]
async fn key_refusal_preserves_reset_without_identifying_issuer() {
    for issuer in [false, true] {
        let r = limited(&[OK], issuer).await;
        consume_limit(&r).await;
        let denied = post(&r).await;
        assert_eq!(denied.status(), 429);
        let h = denied.headers();
        assert_eq!(h["x-should-retry"], "false");
        let reset = h["x-magpie-limit-reset"]
            .to_str()
            .unwrap()
            .parse::<Timestamp>()
            .unwrap();
        let remaining = reset
            .duration_since(r.gateway.services().clock.now())
            .as_secs_f64();
        let after = h["retry-after"].to_str().unwrap().parse::<f64>().unwrap();
        assert!((remaining - after).abs() < 2.0);
        let v = denied.json::<Value>().await.unwrap();
        assert_eq!(v["error"]["message"], "gateway key limit reached");
        assert_eq!(v["error"]["type"], "rate_limit_error");
        assert!(!v.to_string().contains("parent"));
        assert_eq!(r.keys(), ["b1"]);
        r.gateway.services().shutdown().await.unwrap();
        let ledger = SqliteLedger::open(r.home.home()).unwrap();
        let row = ledger.request(2).unwrap().unwrap().record;
        assert!(row.rejected);
        assert_eq!(
            (row.status, row.err_type.as_str(), row.input),
            (429, "gateway_key_limit", 0)
        );
        assert!(ledger.request(3).unwrap().is_none());
        ledger.close().unwrap();
    }
}

#[tokio::test]
async fn key_ledger_unavailable_is_not_exhaustion() {
    let r = limited(&[], false).await;
    let db = Connection::open(r.home.path("usage.sqlite3")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let denied = post(&r).await;
    db.execute_batch("ROLLBACK").unwrap();
    assert_eq!(denied.status(), 503);
    assert_eq!(denied.headers()["x-should-retry"], "false");
    assert!(!denied.headers().contains_key("x-magpie-limit-reset"));
    assert!(!denied.headers().contains_key("retry-after"));
    let v = denied.json::<Value>().await.unwrap();
    assert_eq!(v["error"]["message"], "gateway key limit unavailable");
    assert_eq!(v["error"]["type"], "api_error");
    assert!(r.keys().is_empty());
    r.gateway.services().shutdown().await.unwrap();
    let ledger = SqliteLedger::open(r.home.home()).unwrap();
    let row = ledger.request(1).unwrap().unwrap().record;
    assert!(row.rejected);
    assert_eq!(
        (row.status, row.err_type.as_str()),
        (503, "gateway_key_limit_off")
    );
    ledger.close().unwrap();
}

#[tokio::test]
async fn protocol_limits_distinguish_refusal_from_unavailable() {
    for exhausted in [false, true] {
        let r = limited(&[OK], false).await;
        if exhausted {
            consume_limit(&r).await;
        } else {
            Connection::open(r.home.path("usage.sqlite3")).unwrap().execute_batch("CREATE TRIGGER damaged BEFORE INSERT ON usage_holds BEGIN SELECT RAISE(ABORT,'damaged'); END").unwrap();
        }
        let (code, kind, status, message) = if exhausted {
            (
                429,
                "rate_limit_error",
                "RESOURCE_EXHAUSTED",
                "gateway key limit reached",
            )
        } else {
            (
                503,
                "api_error",
                "UNAVAILABLE",
                "gateway key limit unavailable",
            )
        };
        for (path, body) in [
            (
                "/v1/messages",
                json!({"model":"b/m","max_tokens":8,"messages":[{"role":"user","content":"hi"}]}),
            ),
            ("/v1/responses", json!({"model":"b/m","input":"hi"})),
            (
                "/v1beta/models/b/m:generateContent",
                json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}),
            ),
        ] {
            let reply = r.post(path, body).await;
            assert_eq!(reply.status().as_u16(), code, "{path}");
            let headers = reply.headers();
            assert_eq!(headers["x-should-retry"], "false");
            for name in ["retry-after", "x-magpie-limit-reset"] {
                assert_eq!(headers.contains_key(name), exhausted, "{path} {name}");
            }
            let delay = exhausted.then(|| {
                headers["retry-after"]
                    .to_str()
                    .unwrap()
                    .parse::<u64>()
                    .unwrap()
            });
            let body = reply.json::<Value>().await.unwrap();
            assert_eq!(body["error"]["message"], message);
            if path == "/v1/responses"
                && let Some(seconds) = delay.filter(|s| *s > 300)
            {
                assert_eq!(body["error"]["type"], "usage_limit_reached");
                assert_eq!(body["error"]["resets_in_seconds"], seconds);
            } else if path.starts_with("/v1beta/") {
                assert_eq!(body["error"]["code"], code);
                assert_eq!(body["error"]["status"], status);
            } else {
                assert_eq!(body["error"]["type"], kind);
                if path == "/v1/messages" {
                    assert_eq!(body["type"], "error");
                }
            }
        }
        assert_eq!(r.keys().len(), usize::from(exhausted));
        r.gateway.services().shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn count_does_not_reserve_an_exhausted_key() {
    let r = limited(&[OK], false).await;
    consume_limit(&r).await;
    assert_eq!(post(&r).await.status(), 429);
    let v = r.post("/v1/messages/count_tokens", request("b/m")).await;
    assert_eq!(v.status(), 200);
    assert!(
        v.json::<Value>().await.unwrap()["input_tokens"]
            .as_i64()
            .unwrap()
            > 0
    );
    assert_eq!(r.keys(), ["b1"]);
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn paid_attempt_exhausts_key_before_reacquiring_after_a_wait() {
    let paid = (
        503,
        r#"{"error":{"message":"paid wait"},"usage":{"prompt_tokens":6,"completion_tokens":2}}"#,
    );
    let r = limited(&[paid], false).await;
    let clock = frozen();
    let pending = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .json(&request("b/m"));
    let task = tokio::spawn(async move { pending.send().await.unwrap() });
    super::patience::waiting(&r, 1).await;
    tokio::time::advance(Duration::from_millis(9002)).await;
    super::patience::until(|| task.is_finished()).await;
    drop(clock);
    let reply = task.await.unwrap();
    assert_eq!(reply.status(), 429);
    assert_eq!(reply.headers()["x-should-retry"], "false");
    assert!(reply.headers().contains_key("x-magpie-limit-reset"));
    assert!(reply.headers().contains_key("retry-after"));
    let error = reply.json::<Value>().await.unwrap();
    assert_eq!(error["error"]["type"], "rate_limit_error");
    assert_eq!(error["error"]["message"], "gateway key limit reached");
    assert_eq!(r.keys(), ["b1"]);
    r.gateway.services().shutdown().await.unwrap();
    let ledger = SqliteLedger::open(r.home.home()).unwrap();
    let handoff = ledger.request(1).unwrap().unwrap().record;
    assert!(handoff.handed_on);
    assert_eq!((handoff.input, handoff.output), (6, 2));
    let end = ledger.request(2).unwrap().unwrap().record;
    assert_eq!((end.status, end.input, end.output), (429, 0, 0));
    assert!(end.rejected && !end.handed_on);
    assert!(end.provider.is_empty() && end.provider_key_id.is_empty());
    assert_eq!((end.tries, end.up_bytes, end.queued_ms), (0, 0, 0));
    assert_eq!(end.err_type, "gateway_key_limit");
    assert!(ledger.request(3).unwrap().is_none());
    ledger.close().unwrap();
}
#[tokio::test]
async fn load_only_stops_before_gateway_admission() {
    use moepie_core::budget::Limit;
    use moepie_gateway::{
        body::{Reader, room::Room},
        guard::{Guard, Policy},
        guarded_routes,
    };
    let mut r = Rig::configured(&[OK], |_| {}, true).await;
    let keys = KeyStore::create(&r.home.path(FILE_NAME)).unwrap();
    let key = keys.add("load", NewKey::Generated).unwrap();
    keys.edit(
        &key.key.id,
        &keys.list().unwrap().revision,
        Edit::Limit(
            None,
            Limit {
                tokens: 1,
                ..Default::default()
            },
        ),
        SystemClock.now(),
    )
    .unwrap();
    let guard = Guard {
        policy: Arc::new(Policy::new(None, "")),
        keys,
        throttle: Default::default(),
        clock: r.gateway.services().clock.clone(),
    };
    let app = guarded_routes(
        r.gateway.clone(),
        Reader::catalog(Room::for_memory(0)),
        Router::new(),
        tokio::sync::watch::channel(guard).1,
    );
    let (url, task) = listen(app).await;
    r.tasks.push(task);
    let send = |path: &str, body: Value| {
        r.client
            .post(format!("{url}{path}"))
            .bearer_auth(key.secret())
            .json(&body)
            .send()
    };
    for expected in [200, 429] {
        let res = send(CHAT, request("b/m")).await.unwrap();
        assert_eq!(res.status(), expected);
        res.bytes().await.unwrap();
    }
    let load = send("/api/generate", json!({"model":"b/m"})).await.unwrap();
    assert_eq!(load.status(), 200);
    assert_eq!(load.json::<Value>().await.unwrap()["done_reason"], "load");
    assert_eq!(r.keys(), ["b1"]);
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    assert!(db.request(3).unwrap().is_none());
    db.close().unwrap();
}
#[tokio::test]
async fn responses_socket_checks_each_turn_but_skips_warmups() {
    let r = limited(&[OK], false).await;
    let url = format!("{}/v1/responses", r.url.replace("http:", "ws:"));
    let (mut ws, _) = connect_async(url).await.unwrap();
    for (generate, expected) in [(true, 200), (false, 200), (true, 429), (true, 429)] {
        let v = json!({"type":"response.create","model":"b/m","input":"hi","generate":generate,"stream":true,"store":false});
        ws.send(Message::text(v.to_string())).await.unwrap();
        let mut done = false;
        for _ in 0..32 {
            let event = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let frame: Value = serde_json::from_str(event.to_text().unwrap()).unwrap();
            if frame["type"] == "error" {
                assert_eq!(frame["status"], expected, "{frame}");
                assert_eq!(frame["error"]["message"], "gateway key limit reached");
                assert!(frame["headers"]["retry-after"].is_string());
                done = true;
                break;
            }
            if frame["type"] == "response.completed" {
                assert_eq!(expected, 200, "{frame}");
                if !generate {
                    assert_eq!(frame["response"]["usage"]["total_tokens"], 0);
                }
                done = true;
                break;
            }
        }
        assert!(done);
    }
    ws.close(None).await.unwrap();
    assert_eq!(r.keys(), ["b1"]);
    r.gateway.services().shutdown().await.unwrap();
}

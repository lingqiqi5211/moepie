use super::*;
use futures_util::SinkExt;
use moepie_core::{
    access::{FILE_NAME, Issuer, KeyStore, NewKey},
    budget::Limits,
    clock::Timestamp,
};
use rusqlite::Connection;
use tokio_tungstenite::{connect_async, tungstenite::Message};

async fn limited(steps: &[Step], issuer: bool) -> Rig {
    limited_identity(steps, issuer).await.0
}
async fn limited_identity(
    steps: &[Step],
    issuer: bool,
) -> (Rig, Arc<moepie_core::access::Identity>) {
    let mut r = Rig::configured(steps, |_| {}, true).await;
    let keys = KeyStore::create(&r.home.path(FILE_NAME)).unwrap();
    let key = keys.add("limited", NewKey::Generated).unwrap();
    let mut who = keys.check(key.secret(), SystemClock.now()).unwrap();
    who.models = vec!["b/m".into()];
    let limits = Limits::read(Ok(br#"[{"period":"day","tokens":1}]"#)).unwrap();
    if issuer {
        who.issuer = Some(Issuer {
            key_id: "parent-id".into(),
            key_name: "private-parent".into(),
            limits,
        });
    } else {
        who.limits = limits;
    }
    let who = Arc::new(who);
    let (url, task) = listen(moepie_gateway::routes(r.gateway.authenticated(who.clone()))).await;
    r.tasks.push(task);
    r.url = url;
    (r, who)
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
    super::ledger::settled(r, 1).await;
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
    assert_eq!(end.err_type, "gateway_key_limit");
    assert!(ledger.request(3).unwrap().is_none());
    ledger.close().unwrap();
}
#[tokio::test]
async fn load_only_stops_before_gateway_admission() {
    use moepie_gateway::{
        ollama::{self, Mode},
        own::{Call, models::Inventory},
    };
    let (r, who) = limited_identity(&[OK], false).await;
    consume_limit(&r).await;
    assert_eq!(post(&r).await.status(), 429);
    let generation = &r.frame.generation;
    let inv = Inventory {
        catalog: &generation.catalog,
        groups: &generation.groups,
        preferences: &Default::default(),
        accounts: &[],
        extra: &[],
    };
    let req = axum::http::Request::post("/api/generate")
        .body(br#"{"model":"b/m"}"#.as_slice())
        .unwrap();
    let call = Call {
        request: &req,
        who: Some(&who),
        local: false,
        agent: "fixture",
    };
    let load = ollama::prepare(call, &inv, Mode::Generate, SystemClock.now())
        .err()
        .unwrap();
    assert_eq!(load.status(), 200);
    let body = axum::body::to_bytes(load.into_body(), 4096).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["done_reason"],
        "load"
    );
    assert_eq!(r.keys(), ["b1"]);
    r.gateway.services().shutdown().await.unwrap();
}
#[tokio::test]
async fn responses_socket_checks_each_turn_but_skips_warmups() {
    let r = limited(&[OK], false).await;
    let url = format!("{}/v1/responses", r.url.replace("http:", "ws:"));
    let (mut ws, _) = connect_async(url).await.unwrap();
    let mut calls = 0;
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
        // A denial appends its own record. The following reservation should
        // see the exhausted key, without racing that independent writer.
        calls += i64::from(generate);
        super::ledger::settled(&r, calls).await;
    }
    ws.close(None).await.unwrap();
    assert_eq!(r.keys(), ["b1"]);
    r.gateway.services().shutdown().await.unwrap();
}

use super::*;
use axum::{
    Router,
    body::Body,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use futures_util::{StreamExt, stream};
use moepie_core::{
    clock::Clock,
    outage::{Reason, RestTable, Served, Target},
    providers::{ProviderFile, ProviderSettings, ProviderStore},
    usage::{Ledger, SqliteLedger},
};
use serde_json::json;
use std::{future::IntoFuture, io};
use tokio::sync::Notify;

async fn vendor(release: Arc<Notify>) -> Response {
    let first = stream::once(async {
        Ok::<_, io::Error>(
            "data: {\"id\":\"test\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"first\"}}]}\n\n",
        )
    });
    let tail = stream::once(async move {
        release.notified().await;
        Ok::<_, io::Error>(
            "data: {\"id\":\"test\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"last\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3}}\n\ndata: [DONE]\n\n",
        )
    });
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(first.chain(tail)),
    )
        .into_response()
}

fn check_disk(h: &TestSandbox, caller: &str, lane: &str) {
    let dir = h.home().join("v2");
    let ledger = SqliteLedger::open(&dir).unwrap();
    let rows = ledger
        .requests(&Default::default(), &Default::default())
        .unwrap()
        .items;
    assert_eq!(rows.len(), 2);
    let record = &rows
        .iter()
        .find(|x| x.record.provider == "live")
        .unwrap()
        .record;
    assert_eq!(record.agent, "codex");
    assert_eq!(record.caller_key_id, caller);
    assert_eq!((record.input, record.output), (5, 3));
    ledger.close().unwrap();
    let now = SystemClock.now();
    let mut served = Served::default();
    served.load(&dir, now).unwrap();
    assert!(served.latest("live", now).is_some());
    let mut rests = RestTable::default();
    rests.load(&dir, |key| key == lane, now).unwrap();
    let rest = rests
        .active(
            Target {
                key: lane,
                model: "m",
                ..Default::default()
            },
            now,
        )
        .unwrap();
    assert_eq!((rest.status, rest.reason), (402, Reason::Credit));
}

#[tokio::test]
async fn stream_ends_before_the_last_save_including_usage_and_rests() {
    let h = shared();
    let upstream = socket().await;
    let addr = address(&upstream);
    let release = Arc::new(Notify::new());
    let tail = release.clone();
    let routes = Router::new()
        .route(CHAT, post(move || vendor(tail.clone())))
        .route(
            "/empty/v1/chat/completions",
            post(async || {
                (
                    StatusCode::PAYMENT_REQUIRED,
                    axum::Json(json!({"error":{"message":"out of credit"}})),
                )
            }),
        );
    let peer = tokio::spawn(axum::serve(upstream, routes).into_future());
    let file = ProviderFile::open(&h.home().join("v2/providers.json")).unwrap();
    for (id, prefix) in [("empty", "/empty"), ("live", "")] {
        let mut p = ProviderSettings::new(id);
        p.endpoints.chat = Some(format!("http://{addr}{prefix}/v1"));
        p.add_keys(&["fixture"], None).unwrap();
        p.models.push("m".into());
        file.insert(p).unwrap();
    }
    let srv = TestServer::start(&h, environment()).await;
    let lane = format!(
        "empty#{}",
        srv.runtime
            .pin()
            .generation
            .providers
            .get("empty")
            .unwrap()
            .keys[0]
            .id
    );
    let key = srv
        .control
        .keys()
        .add("stream", NewKey::Custom(KEY))
        .unwrap();
    let post = |model: &str, stream: bool| {
        srv.request(Method::POST, CHAT).header(PAGE, "1").header("user-agent", "codex").bearer_auth(KEY)
        .json(&json!({"model":model,"stream":stream,"messages":[{"role":"user","content":"hello"}]}))
    };
    expect(post("empty/m", false), 402).await;
    let mut response = post("live/m", true).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let mut data = String::new();
    while !data.contains("first") {
        let chunk = response.chunk().await.unwrap().unwrap();
        data.push_str(std::str::from_utf8(&chunk).unwrap());
    }
    assert_eq!(srv.trace.busy().codex, 1);
    srv.stop.send(()).unwrap();
    timeout(Duration::from_secs(5), async {
        while srv.control.address().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!srv.task.is_finished());
    release.notify_one();
    let tail = response.text().await.unwrap();
    assert!(tail.contains("last") && tail.contains("[DONE]"), "{tail}");
    timeout(Duration::from_secs(10), srv.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(srv.trace.busy().codex, 0);
    check_disk(&h, &key.key.id, &lane);
    peer.abort();
}

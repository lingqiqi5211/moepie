//! Backend API traffic must never escape the fixture network.
use super::*;
use futures_util::SinkExt;
use tokio_tungstenite::{connect_async, tungstenite::Message};
const POST: &str = "/backend-api/codex/responses";
const MODELS: &str = "/backend-api/codex/models?client_version=1";
pub(super) const SEALED: &str = r#"{"id":"resp_c","status":"completed","output":[{"type":"compaction","encrypted_content":"sealed-result"}],"usage":{"input_tokens":8,"output_tokens":2}}"#;
pub(super) fn fixture(case: &str, first: bool) -> Option<Response> {
    Some(match case {
        "invalid" => reply((400, "fixture invalid parameter")),
        "pool" if !first => reply((200, SEALED)),
        "models" => axum::Json(json!({"models":[{"slug":"from-client"}]})).into_response(),
        "cut" if first => reply((
            200,
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"compaction\",\"encrypted_content\":\"discard-me\"}}\n\n",
        )),
        "native_json" => reply((200, NAMED)),
        "native_stream" => Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(named_stream()))
            .unwrap(),
        "native_partial" if first => reply((
            200,
            "data: {\"type\":\"response.incomplete\",\"response\":{\"status\":\"incomplete\",\"error\":{\"status\":400,\"code\":\"context_length_exceeded\",\"message\":\"maximum context length exceeded\"}}}\n\n",
        )),
        "native_quota" | "native_limit" | "native_seal" | "native_partial" if !first => {
            reply((200, SEALED))
        }
        "native" | "cut" | "drop" | "own" | "relay-isolation" => reply((200, SEALED)),
        "retry" if first => reply((400, "unsupported_input_item")),
        _ => return None,
    })
}
#[tokio::test]
async fn google_denial_retains_json_detail() {
    let a = AccountRig::new("gemini", "invalid").await;
    let r = &a.rig;
    let response = r.post(CHAT, request("a/m")).await;
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, 400, "{text}");
    assert!(text.contains("fixture invalid parameter"), "{text}");
    assert_eq!(r.keys(), ["sk-fake-first"]);
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}
fn trigger() -> Value {
    json!({"model":"a/m","stream":true,"input":[{"role":"user","content":"fruit"},{"type":"compaction_trigger"}]})
}
#[tokio::test]
async fn summary_retry_without_a_route_falls_back_and_counts_failures() {
    let a = AccountRig::new(CHATGPT, "no_route").await;
    let r = &a.rig;
    let mut input = trigger();
    input["prompt_cache_key"] = "no-route".into();
    for n in 1..=3 {
        let response = r.post(POST, input.clone()).await;
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, 200, "{text}");
        assert!(
            text.contains("response.completed") && text.contains("encrypted_content"),
            "{text}"
        );
        assert_eq!(r.keys().len(), n);
    }
    let response = r.post(POST, input).await;
    assert_eq!(response.status(), 400);
    assert!(response.text().await.unwrap().contains("failed repeatedly"));
    assert_eq!(r.keys().len(), 3);
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn native_failure_retains_context_error() {
    for case in ["native_limit", "native_partial"] {
        let a = AccountRig::new(CHATGPT, case).await;
        let r = &a.rig;
        let response = r.post(POST, trigger()).await;
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, 400, "{case} {text}");
        assert!(text.contains("maximum context length exceeded"), "{text}");
        assert_eq!(r.keys(), ["sk-fake-first"]);
        r.gateway.services().shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn native_failure_corrects_rejected_reasoning_before_switching() {
    let a = AccountRig::new(CHATGPT, "native_seal").await;
    let r = &a.rig;
    let mut input = trigger();
    input["input"].as_array_mut().unwrap().insert(
        0,
        json!({"type":"reasoning", "encrypted_content":"gAAAAABc-1_=="}),
    );
    let response = r.post(POST, input).await;
    assert_eq!(response.text().await.unwrap(), SEALED);
    assert_eq!(r.keys(), ["sk-fake-first"; 2]);
    let sent = r.seen.lock().unwrap().clone();
    assert!(sent[0].1.to_string().contains("gAAAAABc-1_=="));
    assert!(!sent[1].1.to_string().contains("gAAAAABc-1_=="));
    assert!(sent[1].1.to_string().contains("compaction_trigger"));
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn native_failure_routes_rate_limit_to_next_account() {
    let a = AccountRig::new(CHATGPT, "native_quota").await;
    let r = &a.rig;
    let response = r.post(POST, trigger()).await;
    assert_eq!(response.text().await.unwrap(), SEALED);
    assert_eq!(r.keys(), ["sk-fake-first", "sk-fake-next"]);
    let trace = super::super::cases::route(r);
    assert_eq!(trace.tries[0].result.status, 429);
    assert!(trace.tries[0].result.rested);
    r.gateway.services().shutdown().await.unwrap();
}

const NAMED: &str = r#"{"model":"served-1","status":"completed","output":[{"type":"compaction","encrypted_content":"sealed-result"}]}"#;
fn named_stream() -> String {
    use std::fmt::Write as _;
    let mut stream = String::new();
    for (kind, model) in [
        ("response.created", "served-1"),
        ("response.in_progress", ""),
        ("response.in_progress", &"x".repeat(1025)),
    ] {
        let event = json!({"type":kind, "response":{"model":model}});
        write!(stream, "data: {event}\n\n").unwrap();
    }
    stream.push_str("data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"compaction\",\"encrypted_content\":\"sealed-result\"}]}}\n\n");
    stream
}

#[tokio::test]
async fn native_compaction_records_the_name_and_identifies_the_member() {
    for (case, raw, restricted) in [
        ("native_json", NAMED.to_owned(), false),
        ("native_stream", named_stream(), false),
        ("native_stream", named_stream(), true),
    ] {
        let mut a = AccountRig::new(CHATGPT, case).await;
        if restricted {
            a.restrict(&["a/first"]).await;
        }
        let r = &a.rig;
        let reply = r.post(POST, trigger()).await;
        let headers = reply.headers().clone();
        assert_eq!(reply.text().await.unwrap(), raw);
        assert_eq!(super::super::cases::route(r).result.served, "served-1");
        r.gateway.services().shutdown().await.unwrap();
        let db = SqliteLedger::open(r.home.home()).unwrap();
        let row = db.request(1).unwrap().unwrap().record;
        assert_eq!(row.served, "served-1");
        db.close().unwrap();
        if restricted {
            assert!(!headers.contains_key("x-magpie-provider"));
            assert!(!headers.contains_key("x-magpie-model"));
        } else {
            assert_eq!(headers["x-magpie-provider"], "a");
            assert_eq!(headers["x-magpie-model"], "a/m");
        }
    }
}

#[tokio::test]
async fn sealed_only_after_whole_delivery() {
    for case in ["native", "cut"] {
        let a = AccountRig::new(CHATGPT, case).await;
        let r = &a.rig;
        let reply = r.post(POST, trigger()).await;
        let status = reply.status();
        let body = reply.text().await.unwrap();
        assert_eq!(status, 200, "{body}");
        assert_eq!(body, SEALED);
        let expected = if case == "cut" { "next" } else { "first" };
        assert_eq!(a.host.checkpoints.lock().unwrap().len(), 1);
        assert_eq!(
            a.host.checkpoints.lock().unwrap()[0].2.key,
            format!("a@{expected}")
        );
        assert_eq!(r.keys().len(), if case == "cut" { 2 } else { 1 });
        assert!(
            r.seen.lock().unwrap()[0]
                .1
                .to_string()
                .contains("compaction_trigger")
        );
        a.settled().await;
    }
}
#[tokio::test]
async fn discarded_body_has_no_writer() {
    async fn discard(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
        let mut res = next.run(request).await;
        assert_eq!(res.status(), 200);
        let mut body = std::mem::take(res.body_mut()).into_data_stream();
        assert_eq!(body.next().await.unwrap().unwrap(), SEALED);
        StatusCode::NO_CONTENT.into_response()
    }
    let mut a = AccountRig::new(CHATGPT, "drop").await;
    let app =
        moepie_gateway::routes(a.rig.gateway.clone()).layer(axum::middleware::from_fn(discard));
    let (url, task) = listen(app).await;
    a.rig.url = url;
    a.rig.tasks.push(task);
    assert_eq!(a.rig.post(POST, trigger()).await.status(), 204);
    assert!(a.host.checkpoints.lock().unwrap().is_empty());
    a.rig.gateway.services().shutdown().await.unwrap();
}
#[tokio::test]
async fn summary_and_plain_retry() {
    for case in ["summary", "retry"] {
        let a = AccountRig::new(CHATGPT, case).await;
        let r = &a.rig;
        let reply = r.post(POST, trigger()).await;
        let status = reply.status();
        let text = reply.text().await.unwrap();
        assert_eq!(status, 200, "{text}");
        assert!(
            text.contains("response.completed")
                && text.contains(&moepie_protocol::quirks::codex::local_checkpoint("ok")),
            "{text}"
        );
        assert!(a.host.checkpoints.lock().unwrap().is_empty());
        let sent = r.seen.lock().unwrap().clone();
        assert_eq!(sent.len(), if case == "retry" { 2 } else { 1 });
        let input = sent[0].1["input"].to_string();
        assert!(
            input.contains("CONTEXT CHECKPOINT COMPACTION")
                && !input.contains("compaction_trigger"),
            "{input}"
        );
        if case == "retry" {
            assert_ne!(sent[0].1["input"], sent[1].1["input"]);
        }
        r.gateway.services().shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn own_checkpoint_and_relay() {
    let a = AccountRig::new(CHATGPT, "own").await;
    let r = &a.rig;
    let body = json!({"model":"m","input":[{"type":"reasoning","content":[{"text":"private"}]},{"type":"compaction","encrypted_content":moepie_protocol::quirks::codex::local_checkpoint("history")} ]});
    let res = r
        .client
        .post(format!("{}{POST}/compact?x=1", r.url))
        .bearer_auth("fake-client")
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = res.status();
    let text = res.text().await.unwrap();
    assert_eq!(status, 200, "{text}");
    assert_eq!(text, SEALED);
    assert_eq!(r.keys(), ["fake-client"]);
    assert_eq!(
        a.network.urls.lock().unwrap()[0],
        "https://chatgpt.com/backend-api/codex/responses/compact?x=1"
    );
    let sent = r.seen.lock().unwrap()[0].1.to_string();
    assert!(
        !sent.contains("private") && sent.contains("history"),
        "{sent}"
    );
    assert_eq!(a.host.checkpoints.lock().unwrap()[0].2.provider, "codex");
    a.settled().await;
}
#[tokio::test]
async fn scoped_pool_keeps_model_and_resigns_compact() {
    let mut a = AccountRig::new(CHATGPT, "pool").await;
    a.restrict(&["codex/next"]).await;
    let r = &a.rig;
    for path in [POST.to_owned(), format!("{POST}/compact?keep=yes")] {
        let response = r
            .client
            .post(format!("{}{path}", r.url))
            .bearer_auth("fake-client")
            .header("chatgpt-account-id", "first")
            .json(&json!({"model":"m","stream":true,"input":"hello"}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, 200, "{text}");
        if path == POST {
            assert!(text.contains("response.completed"), "{text}");
        } else {
            assert_eq!(text, SEALED);
        }
    }
    assert_eq!(
        *a.network.urls.lock().unwrap(),
        [
            "https://chatgpt.com/backend-api/codex/responses",
            "https://chatgpt.com/backend-api/codex/responses/compact?keep=yes"
        ]
    );
    assert_eq!(r.keys(), ["sk-fake-next", "sk-fake-next"]);
    assert!(
        r.seen
            .lock()
            .unwrap()
            .iter()
            .all(|(_, b)| b["model"] == "m")
    );
    let checkpoints = a.host.checkpoints.lock().unwrap().clone();
    assert_eq!(checkpoints.len(), 1);
    assert!(!checkpoints[0].0.is_empty());
    assert_eq!(checkpoints[0].2.key, "codex@next");
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}
#[tokio::test]
async fn relay_and_scoped_denials() {
    let mut a = AccountRig::new(CHATGPT, "").await;
    let r = &a.rig;
    let path = "/backend-api/codex/misc/status?x=1";
    let res = r
        .client
        .get(format!("{}{path}", r.url))
        .header("x-magpie-private", "hidden")
        .bearer_auth("fake-client")
        .send()
        .await
        .unwrap();
    assert_eq!(res.text().await.unwrap(), ANSWER);
    assert_eq!(
        a.network.urls.lock().unwrap()[0],
        format!("https://chatgpt.com{path}")
    );
    let res = r
        .client
        .post(format!("{}{POST}", r.url))
        .bearer_auth("sk-client")
        .json(&json!({"model":"m","stream":true,"input":"ok"}))
        .send()
        .await
        .unwrap();
    assert!(res.text().await.unwrap().contains("response.completed"));
    assert_eq!(
        a.network.urls.lock().unwrap()[1],
        "https://api.openai.com/v1/responses"
    );
    assert_eq!(r.keys(), ["fake-client", "sk-client"]);
    assert_eq!(r.post(POST, json!({})).await.status(), 400);
    assert_eq!(
        r.post(&format!("{POST}/compact"), trigger()).await.status(),
        400
    );
    assert_eq!(
        r.post(POST, json!({"model":"absent/m"})).await.status(),
        404
    );
    a.restrict(&["a/next"]).await;
    let r = &a.rig;
    assert_eq!(r.post(path, json!({})).await.status(), 403);
    assert_eq!(a.network.urls.lock().unwrap().len(), 2);
    r.gateway.services().shutdown().await.unwrap();
}
#[tokio::test]
async fn client_codex_credential_does_not_reset_or_charge_a_saved_account() {
    let a = AccountRig::new(CHATGPT, "relay-isolation").await;
    let r = &a.rig;
    let reply = r
        .client
        .post(format!("{}{POST}/compact", r.url))
        .bearer_auth("fake-client")
        .header("chatgpt-account-id", "client-only")
        .json(&json!({"model":"m","stream":true,"input":"ok"}))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.text().await.unwrap(), SEALED);
    assert_eq!(r.keys(), ["fake-client"]);
    assert_eq!(*a.network.seats.lock().unwrap(), ["client-only"]);
    assert!(a.host.refreshed.lock().unwrap().is_empty());
    assert!(a.host.week_resets.lock().unwrap().is_empty());
    assert!(
        a.host
            .observations
            .lock()
            .unwrap()
            .iter()
            .all(|(key, _)| key == "codex@client")
    );
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let rows = db
        .requests(&Default::default(), &Default::default())
        .unwrap()
        .items;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].record.provider_account.is_empty());
    db.close().unwrap();
}

#[tokio::test]
async fn merged_and_restricted_lists() {
    let mut a = AccountRig::new(CHATGPT, "models").await;
    for (token, expected) in [(false, "cached"), (true, "from-client")] {
        let r = &a.rig;
        let req = r.client.get(format!("{}{MODELS}", r.url));
        let req = if token {
            req.bearer_auth("fake-client")
        } else {
            req
        };
        let res = req.send().await.unwrap();
        assert!(res.headers().contains_key("etag"));
        let v: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
        let models = v["models"].as_array().unwrap();
        for slug in [expected, "a/m"] {
            assert!(models.iter().any(|x| x["slug"] == slug), "{slug} {v}");
        }
    }
    a.restrict(&["a/absent"]).await;
    let r = &a.rig;
    let res = r
        .client
        .get(format!("{}{MODELS}", r.url))
        .bearer_auth("fake-client")
        .send()
        .await
        .unwrap();
    let text = res.text().await.unwrap();
    assert!(
        !text.contains("a/m") && !text.contains("from-client") && !text.contains("cached"),
        "{text}"
    );
    assert_eq!(
        *a.network.urls.lock().unwrap(),
        [format!("https://chatgpt.com{MODELS}")]
    );
    r.gateway.services().shutdown().await.unwrap();
}
impl moepie_core::catalog::Outbound for Loopback {
    fn client(
        &self,
        url: &reqwest::Url,
        _: Option<&str>,
    ) -> Result<reqwest::ClientBuilder, moepie_core::catalog::FetchError> {
        if self.case.starts_with("net-") {
            self.urls.lock().unwrap().push(format!("upgrade {url}"));
            let proxy = reqwest::Proxy::all(&self.base).unwrap();
            return Ok(reqwest::Client::builder().no_proxy().proxy(proxy));
        }
        self.urls.lock().unwrap().push(format!("denied {url}"));
        Err(moepie_core::catalog::FetchError::Denied)
    }
}
#[tokio::test]
async fn upgrade_policy_cannot_fall_through_to_http() {
    let a = AccountRig::new(CHATGPT, "denied").await;
    let r = &a.rig;
    let response = r
        .post(POST, json!({"model":"m","stream":true,"input":"hello"}))
        .await;
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, 502, "{text}");
    assert_eq!(
        *a.network.urls.lock().unwrap(),
        ["denied https://chatgpt.com/backend-api/codex/responses"]
    );
    assert!(r.keys().is_empty());
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}
#[tokio::test]
async fn socket_routes_the_same_turn() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut a = AccountRig::new(CHATGPT, "").await;
    let key = a.restrict(&["a/next"]).await;
    let r = &a.rig;
    let root = r.url.replace("http://", "ws://");
    let authorized = |token: &str| {
        let mut req = format!("{root}{POST}").into_client_request().unwrap();
        req.headers_mut()
            .insert("x-api-key", token.parse().unwrap());
        req
    };
    assert!(
        matches!(connect_async(authorized("sk-magpie-key-missing")).await,Err(tokio_tungstenite::tungstenite::Error::Http(e)) if e.status()==401)
    );
    assert!(
        matches!(connect_async(format!("{root}{POST}/other")).await,Err(tokio_tungstenite::tungstenite::Error::Http(e)) if e.status()==426)
    );
    let (mut socket, _) = connect_async(authorized(&key)).await.unwrap();
    let turn =
        json!({"type":"response.create","model":"a/m","input":[{"role":"user","content":"hello"}]});
    socket.send(Message::text(turn.to_string())).await.unwrap();
    let mut completed = false;
    for _ in 0..8 {
        let frame = socket_event(&mut socket).await;
        if frame["type"] == "response.completed" {
            completed = true;
            break;
        }
        assert_ne!(frame["type"], "error", "{frame}");
    }
    assert!(completed);
    let store = KeyStore::new(r.home.path(FILE_NAME));
    let list = store.list().unwrap();
    store
        .edit(
            &list.keys[0].id,
            &list.revision,
            moepie_core::access::Edit::Enabled(false),
            SystemClock.now(),
        )
        .unwrap();
    socket.send(Message::text(turn.to_string())).await.unwrap();
    let denied = socket_event(&mut socket).await;
    assert_eq!(denied["type"], "error");
    assert_eq!(denied["status"], 401);
    assert!(!denied.to_string().contains(&key));
    socket.close(None).await.unwrap();
    assert_eq!(r.keys(), ["sk-fake-next"]);
    a.settled().await;
}

pub(super) async fn socket_event<S>(ws: &mut tokio_tungstenite::WebSocketStream<S>) -> Value
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let frame = tokio::time::timeout(Duration::from_secs(6), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(frame.to_text().unwrap()).unwrap()
}

#[tokio::test]
async fn denied_socket_turn_never_requests_usage_before_admission() {
    use moepie_core::access::Edit;
    use moepie_gateway::live::ReadingScope;

    #[derive(Default)]
    struct Probe(Mutex<Vec<&'static str>>);
    impl Accounts for Probe {
        fn readings<'a>(
            &'a self,
            _: &'a Generation,
            _: Timestamp,
        ) -> BoxFuture<'a, Option<Readings>> {
            panic!("unscoped reading on a restricted socket")
        }
        fn route_readings<'a>(
            &'a self,
            _: &'a Frame,
            _: Timestamp,
            scope: ReadingScope<'a>,
        ) -> BoxFuture<'a, Option<Readings>> {
            let stage = match scope {
                ReadingScope::Directory => "directory",
                ReadingScope::Route {
                    providers,
                    identity: Some(key),
                } if providers.is_empty() && key.restricted() => "no permitted providers",
                _ => panic!("unexpected quota access on the denied socket turn"),
            };
            self.0.lock().unwrap().push(stage);
            Box::pin(async { Some(Readings::default()) })
        }
    }
    let probe = Arc::new(Probe::default());
    let mut services = Services::memory(Arc::new(SystemClock));
    services.accounts = Some(probe.clone());
    let frame = account_frame("http://127.0.0.1:0", CHATGPT, "pool");
    let gateway = Gateway::listen(
        move || frame.clone(),
        Default::default(),
        reqwest::Client::builder().no_proxy().build().unwrap(),
        services,
    );
    let home = TestSandbox::new();
    let keys = KeyStore::create(&home.path(FILE_NAME)).unwrap();
    let key = keys.add("socket", NewKey::Generated).unwrap();
    keyed::edit(
        &keys,
        &key,
        Edit::Models(vec!["b/n".into()]),
        SystemClock.now(),
    );
    let (url, task) = listen(keyed::with_key(&gateway, keys, &key)).await;
    let root = url.replace("http://", "ws://");
    let (mut ws, _) = connect_async(format!("{root}{POST}")).await.unwrap();
    let turn = json!({"type":"response.create", "model":"m", "input":"fixture"});
    ws.send(Message::text(turn.to_string())).await.unwrap();
    let reply = socket_event(&mut ws).await;
    ws.close(None).await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    gateway.services().shutdown().await.unwrap();
    assert_eq!(reply["type"], "error", "{reply}");
    assert_eq!(reply["status"], 403, "{reply}");
    assert_eq!(
        *probe.0.lock().unwrap(),
        ["directory", "no permitted providers"]
    );
}

#[tokio::test]
async fn socket_replays_only_the_clients_own_login() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let a = AccountRig::new(CHATGPT, "").await;
    let r = &a.rig;
    let root = r.url.replace("http://", "ws://");
    let mut req = format!("{root}{POST}").into_client_request().unwrap();
    req.headers_mut()
        .insert("authorization", "Bearer sk-client".parse().unwrap());
    let (mut socket, _) = connect_async(req).await.unwrap();
    let turn = json!({"type":"response.create","model":"m","input":"fruit"});
    socket.send(Message::text(turn.to_string())).await.unwrap();
    for _ in 0..8 {
        let frame = socket_event(&mut socket).await;
        assert_ne!(frame["type"], "error", "{frame}");
        if frame["type"] == "response.completed" {
            socket.close(None).await.unwrap();
            assert_eq!(r.keys(), ["sk-client"]);
            assert_eq!(
                *a.network.urls.lock().unwrap(),
                ["https://api.openai.com/v1/responses"]
            );
            assert!(a.host.refreshed.lock().unwrap().is_empty());
            a.settled().await;
            return;
        }
    }
    panic!("missing response.completed");
}

#[tokio::test]
async fn guard_precedes_shared_reader_and_never_forwards_gateway_keys() {
    let mut a = AccountRig::new(CHATGPT, "").await;
    let key = a.restrict(&[]).await;
    let r = &a.rig;
    let post = |body: Vec<u8>| {
        r.client
            .post(format!("{}{POST}", r.url))
            .header("content-type", "application/json")
            .header("content-encoding", "zstd")
            .body(body)
    };
    let blocked = post(vec![1])
        .header("x-api-key", "sk-magpie-key-missing")
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), 401);
    let large = zstd::bulk::compress(&[b' '; 1025], 1).unwrap();
    assert_eq!(post(large).send().await.unwrap().status(), 413);
    let bad = r
        .client
        .post(format!("{}{POST}", r.url))
        .header("content-type", "image/png")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 415);
    assert!(r.keys().is_empty());
    let small = zstd::bulk::compress(br#"{"model":"a/m","input":"guarded"}"#, 1).unwrap();
    assert_eq!(post(small).send().await.unwrap().status(), 200);
    let res = r
        .client
        .get(format!(
            "{}/backend-api/codex/misc/item?key={key}&x=y",
            r.url
        ))
        .bearer_auth(&key)
        .send()
        .await
        .unwrap();
    assert_eq!(res.text().await.unwrap(), ANSWER);
    assert_eq!(r.keys(), ["sk-fake-first", ""]);
    assert_eq!(
        a.network.urls.lock().unwrap()[1],
        "https://chatgpt.com/backend-api/codex/misc/item?x=y"
    );
    r.gateway.services().shutdown().await.unwrap();
}

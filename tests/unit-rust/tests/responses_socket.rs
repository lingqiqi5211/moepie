//! Real upgraded connections, including a provider that never closes HTTP.
use axum::{
    Json, Router,
    body::{Body, Bytes},
    http::HeaderMap,
    response::Response,
    routing::post,
};
use futures_util::{SinkExt, StreamExt, stream};
use moepie_core::providers::GatewayConfig;
use moepie_gateway::Sockets;
use serde_json::{Value, json};
use std::{convert::Infallible, future::IntoFuture, net::SocketAddr, time::Duration};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
    time::timeout,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Error, Message, client::IntoClientRequest},
};

#[path = "responses_socket/live.rs"]
mod live;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type Call = (HeaderMap, Value, oneshot::Sender<Response>);
struct Fixture {
    url: String,
    calls: mpsc::Receiver<Call>,
    sockets: Sockets,
}
async fn within<T>(f: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(6), f)
        .await
        .expect("socket stalled")
}
impl Fixture {
    async fn start() -> Self {
        Self::configured(|_| {}).await
    }
    async fn configured(edit: impl FnOnce(&mut GatewayConfig)) -> Self {
        Self::routed(async |mut config, sockets| {
            edit(&mut config);
            moepie_gateway::with_sockets(config, sockets).unwrap()
        })
        .await
    }
    async fn routed(routes: impl AsyncFnOnce(GatewayConfig, Sockets) -> Router) -> Self {
        let up = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}/v1", up.local_addr().unwrap());
        let cfg = json!({"providers":[{"id":"r","key":"synthetic-provider","models":["m"],"responses":root},{"id":"c","models":["m"],"chat":root}]});
        let (tx, calls) = mpsc::channel::<Call>(8);
        let mock = Router::new().fallback(post(move |h: HeaderMap, Json(q): Json<Value>| {
            let tx = tx.clone();
            async move {
                let (send, reply) = oneshot::channel();
                tx.send((h, q, send)).await.unwrap();
                reply.await.unwrap()
            }
        }));
        tokio::spawn(axum::serve(up, mock).into_future());
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/responses", server.local_addr().unwrap());
        let sockets = Sockets::default();
        let config = GatewayConfig::parse(cfg.to_string().as_bytes()).unwrap();
        let app = routes(config, sockets.clone()).await;
        tokio::spawn(
            axum::serve(
                server,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .into_future(),
        );
        Self {
            url,
            calls,
            sockets,
        }
    }
    async fn connect(&self) -> Socket {
        let mut req = self.url.as_str().into_client_request().unwrap();
        let origin = self.url.replace("ws:", "http:").replace("/responses", "");
        for (key, v) in [
            ("origin", origin.as_str()),
            ("authorization", "Bearer synthetic-caller"),
            ("cookie", "never=forward"),
            ("sec-websocket-extensions", "permessage-deflate"),
            ("openai-beta", "responses_websockets=2026-02-06"),
        ] {
            req.headers_mut().insert(key, v.parse().unwrap());
        }
        let (ws, r) = within(connect_async(req)).await.unwrap();
        assert!(r.headers().get("sec-websocket-extensions").is_none());
        ws
    }
    async fn call(&mut self) -> Call {
        within(self.calls.recv()).await.unwrap()
    }
}
fn turn(input: &str, prev: Option<&str>) -> Value {
    let mut q =
        json!({"type":"response.create","input":input,"stream":true,"store":false,"model":"r/m"});
    if let Some(id) = prev {
        q["previous_response_id"] = id.into();
    }
    q
}
async fn send(ws: &mut Socket, v: Value) {
    within(ws.send(Message::text(v.to_string()))).await.unwrap();
}
async fn next(ws: &mut Socket) -> Value {
    let msg = within(ws.next()).await.unwrap().unwrap();
    serde_json::from_str(msg.to_text().unwrap()).unwrap()
}
#[tokio::test]
async fn distant_reset_ends_the_socket_turn() {
    let mut f = Fixture::start().await;
    let mut ws = f.connect().await;
    send(&mut ws, turn("hi", None)).await;
    let (_, _, tx) = f.call().await;
    let reply = Response::builder()
        .status(429)
        .header("retry-after", "221106")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"error":{"type":"rate_limit_error","message":"weekly quota used up"}}"#,
        ))
        .unwrap();
    tx.send(reply).unwrap();
    let event = next(&mut ws).await;
    assert_eq!(event["status"], 429);
    assert_eq!(event["error"]["type"], "usage_limit_reached");
    assert_eq!(event["error"]["resets_in_seconds"], 221106);
    assert_eq!(
        event["headers"]["x-codex-promo-message"],
        "weekly quota used up"
    );
    assert_eq!(event["headers"]["x-should-retry"], "false");
}

async fn close_code(ws: &mut Socket) -> u16 {
    let Message::Close(Some(frame)) = within(ws.next()).await.unwrap().unwrap() else {
        panic!("missing close")
    };
    frame.code.into()
}
fn sse(first: String) -> (Response, mpsc::Sender<String>) {
    let (tx, mut rx) = mpsc::channel(2);
    tx.try_send(first).unwrap();
    let stream = stream::poll_fn(move |cx| rx.poll_recv(cx).map(|v| v.map(Ok::<_, Infallible>)));
    (
        Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(stream))
            .unwrap(),
        tx,
    )
}
fn frame(v: Value) -> String {
    format!("data: {v}\n\n")
}
fn created(id: &str) -> String {
    frame(
        json!({"type":"response.created","sequence_number":0,"response":{"id":id,"object":"response","status":"in_progress"}}),
    )
}
fn complete(id: &str) -> String {
    frame(
        json!({"type":"response.completed","sequence_number":1,"response":{"id":id,"object":"response","status":"completed","output":[]}}),
    )
}
async fn warm(ws: &mut Socket, text: &str, previous: Option<&str>) -> String {
    let mut q = turn(text, previous);
    q["generate"] = false.into();
    send(ws, q).await;
    assert_eq!(next(ws).await["type"], "response.created");
    let last = next(ws).await;
    assert_eq!(last["response"]["usage"]["total_tokens"], 0);
    last["response"]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn interrupt_retains_only_delivered_calls_and_their_reasoning() {
    let mut f = Fixture::start().await;
    let mut ws = f.connect().await;
    let id = warm(&mut ws, "first", None).await;
    send(&mut ws, turn("second", Some(&id))).await;
    let (headers, q, reply) = f.call().await;
    assert_eq!(headers["authorization"], "Bearer synthetic-provider");
    for h in ["cookie", "openai-beta", "sec-websocket-key", "upgrade"] {
        assert!(headers.get(h).is_none());
    }
    assert_eq!(q["input"][0]["content"], "first");
    for key in ["type", "previous_response_id", "generate"] {
        assert!(q.get(key).is_none());
    }
    let thought = json!({"type":"reasoning","id":"r1"});
    let call = json!({"type":"custom_tool_call","call_id":"call_1","name":"run","input":"pwd"});
    let mut raw = created("inflight");
    for (i, item) in [
        thought.clone(),
        json!({"type":"message","phase":"commentary"}),
        call.clone(),
        json!({"type":"reasoning","id":"discard"}),
    ]
    .into_iter()
    .enumerate()
    {
        raw += &frame(
            json!({"type":"response.output_item.done","sequence_number":i+1,"output_index":i,"item":item}),
        );
    }
    raw += &frame(
        json!({"type":"response.output_item.added","sequence_number":5,"output_index":4,"item":{"type":"function_call","call_id":"unfinished"}}),
    );
    let (r, up) = sse(raw);
    reply.send(r).unwrap();
    for i in 0..6 {
        assert_eq!(next(&mut ws).await["sequence_number"], i);
    }
    for (id, kind) in [
        ("other", "response.interrupt.failed"),
        ("inflight", "response.interrupt.accepted"),
    ] {
        send(
            &mut ws,
            json!({"type":"response.interrupt","response_id":id}),
        )
        .await;
        assert_eq!(next(&mut ws).await, json!({"type":kind,"response_id":id}));
    }
    let end = next(&mut ws).await;
    assert_eq!(end["type"], "response.incomplete");
    assert_eq!(
        end["response"]["incomplete_details"]["reason"],
        "interrupted"
    );
    within(up.closed()).await;
    let mut foreign = f.connect().await;
    send(&mut foreign, turn("no", Some("inflight"))).await;
    assert_eq!(
        next(&mut foreign).await["error"]["code"],
        "previous_response_not_found"
    );
    let result = json!({"type":"custom_tool_call_output","call_id":"call_1","output":"ok"});
    let mut req = turn("", Some("inflight"));
    req["input"] = json!([result]);
    send(&mut ws, req).await;
    let (_, q, reply) = f.call().await;
    assert_eq!(q["input"].as_array().unwrap().len(), 5);
    assert_eq!(q["input"][2], thought);
    assert_eq!(q["input"][3], call);
    assert_eq!(q["input"][4], result);
    reply
        .send(sse(created("third") + &complete("third")).0)
        .unwrap();
    for _ in 0..2 {
        next(&mut ws).await;
    }
    send(&mut ws, turn("fourth", Some("third"))).await;
    let (_, q, reply) = f.call().await;
    assert_eq!(q["input"].as_array().unwrap().len(), 6);
    assert_eq!(q["input"][4], result);
    reply.send(sse(complete("fourth")).0).unwrap();
    assert_eq!(next(&mut ws).await["type"], "response.completed");
}

#[tokio::test]
async fn interrupted_text_is_discarded_and_only_current_instructions_reach_the_provider() {
    let mut f = Fixture::start().await;
    let mut ws = f.connect().await;
    let mut req = turn("first", None);
    req["instructions"] = "only the first".into();
    send(&mut ws, req).await;
    let (_, _, reply) = f.call().await;
    let partial = frame(json!({"type":"response.output_text.delta","delta":"cut"}));
    let (r, up) = sse(created("a") + &partial);
    reply.send(r).unwrap();
    assert_eq!(next(&mut ws).await["response"]["id"], "a");
    assert_eq!(next(&mut ws).await["delta"], "cut");
    send(
        &mut ws,
        json!({"type":"response.interrupt","response_id":"a"}),
    )
    .await;
    assert_eq!(next(&mut ws).await["type"], "response.interrupt.accepted");
    assert_eq!(next(&mut ws).await["response"]["output"], json!([]));
    within(up.closed()).await;
    let mut prev = "a".to_string();
    let mut expected = vec![json!({"type":"message","role":"user","content":"first"})];
    for i in 1..=3 {
        let id = format!("answer-{i}");
        let mut req = turn(&i.to_string(), Some(&prev));
        req["instructions"] = format!("only-{i}").into();
        send(&mut ws, req).await;
        let (_, q, reply) = f.call().await;
        expected.push(json!({"type":"message","role":"user","content":i.to_string()}));
        assert_eq!(q["input"], json!(expected));
        assert_eq!(q["instructions"], format!("only-{i}"));
        let item = json!({"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":id}]});
        let done = frame(json!({"type":"response.output_item.done","item":item,"output_index":0}));
        reply
            .send(sse(created(&id) + &done + &complete(&id)).0)
            .unwrap();
        for event in [
            "response.created",
            "response.output_item.done",
            "response.completed",
        ] {
            assert_eq!(next(&mut ws).await["type"], event);
        }
        expected.push(item);
        prev = id;
    }
}

#[tokio::test]
async fn generate_true_is_only_a_socket_control() {
    let mut f = Fixture::start().await;
    let mut ws = f.connect().await;
    let mut req = turn("go", None);
    req["generate"] = true.into();
    req["metadata"] = json!({"generate":"user data"});
    send(&mut ws, req).await;
    let (_, q, reply) = f.call().await;
    assert!(q.get("generate").is_none());
    assert_eq!(q["metadata"]["generate"], "user data");
    reply.send(sse(complete("ok")).0).unwrap();
    assert_eq!(next(&mut ws).await["type"], "response.completed");
}

#[tokio::test]
async fn retry_after_reaches_only_the_refused_socket_turn() {
    // Each fake lane has exactly one refusal. Keep the second turn on the same
    // socket but outside the first lane's cooldown. A bare 429 is asked again
    // a moment later, so the turn without the header is refused for good.
    let mut f = Fixture::configured(|config| {
        for provider in &mut config.providers.providers {
            provider.options.patience_seconds = -1;
        }
    })
    .await;
    let mut ws = f.connect().await;
    for (model, status, delay) in [("r/m", 429, Some("37")), ("c/m", 400, None)] {
        let mut q = turn("try", None);
        q["model"] = model.into();
        send(&mut ws, q).await;
        let (_, _, reply) = f.call().await;
        let mut error = Response::builder()
            .status(status)
            .header("content-type", "application/json");
        if let Some(delay) = delay {
            error = error.header("retry-after", delay);
        }
        reply
            .send(
                error
                    .body(Body::from(r#"{"error":{"message":"slow down"}}"#))
                    .unwrap(),
            )
            .unwrap();
        let event = next(&mut ws).await;
        assert_eq!(event["type"], "error");
        assert_eq!(event["status"], status);
        assert_eq!(event["headers"]["retry-after"].as_str(), delay);
    }
}

#[tokio::test]
async fn invalid_completed_event_closes_the_socket() {
    let mut f = Fixture::start().await;
    let mut ws = f.connect().await;
    send(&mut ws, turn("invalid", None)).await;
    let (_, _, reply) = f.call().await;
    reply
        .send(
            sse(frame(
                json!({"type":"response.completed","response":{"id":42}}),
            ))
            .0,
        )
        .unwrap();
    let Message::Close(Some(frame)) = within(ws.next()).await.unwrap().unwrap() else {
        panic!("missing error close")
    };
    assert_eq!(u16::from(frame.code), 1011);
    assert_eq!(
        frame.reason.as_str(),
        "the reply ended before response.completed"
    );
}

#[tokio::test]
async fn failed_stream_is_not_a_handle_and_disconnect_cancels_the_next_turn() {
    let mut f = Fixture::start().await;
    let mut ws = f.connect().await;
    send(&mut ws, turn("cut", None)).await;
    let (_, _, reply) = f.call().await;
    reply.send(sse(created("cut")).0).unwrap();
    assert_eq!(next(&mut ws).await["type"], "response.created");
    assert_eq!(next(&mut ws).await["type"], "response.failed");
    send(&mut ws, turn("more", Some("cut"))).await;
    assert_eq!(
        next(&mut ws).await["error"]["code"],
        "previous_response_not_found"
    );
    send(&mut ws, turn("new", None)).await;
    let (_, _, reply) = f.call().await;
    let (r, up) = sse(created("open"));
    reply.send(r).unwrap();
    assert_eq!(next(&mut ws).await["response"]["id"], "open");
    drop(ws);
    within(up.closed()).await;
}

#[tokio::test]
async fn completed_socket_turn_is_immediately_visible_to_http() {
    let mut f = Fixture::start().await;
    let mut ws = f.connect().await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = f.url.replacen("ws:", "http:", 1);
    // Reusing a provider ID must replace the old entry before the terminal
    // frame is visible, even if the provider keeps the HTTP stream open.
    for text in ["first", "replacement"] {
        let mut q = turn(text, None);
        q["store"] = true.into();
        send(&mut ws, q).await;
        let (_, _, reply) = f.call().await;
        let (response, upstream) = sse(created("same") + &complete("same"));
        reply.send(response).unwrap();
        assert_eq!(next(&mut ws).await["type"], "response.created");
        assert_eq!(next(&mut ws).await["type"], "response.completed");
        let request = client.post(&url).json(&json!({
            "model":"r/m", "input":"bridge", "previous_response_id":"same", "store":false
        }));
        let inspect = async {
            let (_, q, reply) = f.call().await;
            assert!(q.get("previous_response_id").is_none());
            assert_eq!(q["input"].as_array().unwrap().len(), 2);
            assert_eq!(q["input"][0]["content"], text);
            assert_eq!(q["input"][1]["content"], "bridge");
            reply.send(sse(complete("bridge")).0).unwrap();
        };
        let (response, ()) = tokio::join!(within(request.send()), inspect);
        assert!(response.unwrap().status().is_success());
        within(upstream.closed()).await;
    }
}

#[tokio::test]
async fn drain_closes_idle_and_finishes_only_the_active_turn() {
    let mut f = Fixture::start().await;
    let mut idle = f.connect().await;
    let mut ws = f.connect().await;
    send(&mut ws, turn("busy", None)).await;
    let (_, _, reply) = f.call().await;
    let (r, up) = sse(created("open"));
    reply.send(r).unwrap();
    assert_eq!(next(&mut ws).await["response"]["id"], "open");
    f.sockets.drain();
    assert_eq!(close_code(&mut idle).await, 1001);
    assert!(matches!(within(connect_async(&f.url)).await,Err(Error::Http(r)) if r.status()==503));
    up.send(complete("open")).await.unwrap();
    assert_eq!(next(&mut ws).await["type"], "response.completed");
    assert_eq!(close_code(&mut ws).await, 1001);
    within(f.sockets.empty()).await;
}

#[tokio::test]
async fn server_shutdown_waits_for_the_active_socket_before_returning() {
    let up = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}/v1", up.local_addr().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gateway.json");
    std::fs::write(
        &path,
        json!({"providers":[{"id":"r","models":["m"],"responses":root}]}).to_string(),
    )
    .unwrap();
    let (tx, mut rx) = mpsc::channel(2);
    let mock = Router::new().fallback(post(move || {
        let (r, up) = sse(created("active"));
        tx.try_send(up).unwrap();
        async move { r }
    }));
    let upstream = tokio::spawn(axum::serve(up, mock).into_future());
    let addr = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let url = format!("ws://{addr}/responses");
    let (stop, stopped) = oneshot::channel();
    let mut server = tokio::spawn(moepie_server::serve(addr, Some(path), async {
        let _ = stopped.await;
    }));
    let mut ws = within(async {
        loop {
            if let Ok((ws, _)) = connect_async(&url).await {
                break ws;
            }
            assert!(!server.is_finished());
            tokio::task::yield_now().await;
        }
    })
    .await;
    let (mut idle, _) = within(connect_async(&url)).await.unwrap();
    send(&mut ws, turn("busy", None)).await;
    let stream = within(rx.recv()).await.unwrap();
    assert_eq!(next(&mut ws).await["type"], "response.created");
    send(&mut ws, turn("queued", None)).await;
    send(
        &mut ws,
        json!({"type":"response.interrupt","response_id":"wrong"}),
    )
    .await;
    assert_eq!(next(&mut ws).await["type"], "response.interrupt.failed");
    stop.send(()).unwrap();
    assert_eq!(close_code(&mut idle).await, 1001);
    assert!(futures_util::poll!(&mut server).is_pending());
    stream.send(complete("active")).await.unwrap();
    assert_eq!(next(&mut ws).await["type"], "response.completed");
    assert_eq!(close_code(&mut ws).await, 1001);
    within(server).await.unwrap().unwrap();
    assert!(rx.try_recv().is_err());
    upstream.abort();
    let _ = upstream.await;
}

#[tokio::test]
async fn custom_socket_host_only_needs_trust_for_browser_requests() {
    let f = Fixture::start().await;
    let custom = || {
        let mut request = f.url.as_str().into_client_request().unwrap();
        request
            .headers_mut()
            .insert("host", "gw.local:8123".parse().unwrap());
        request
    };
    for (header, value) in [
        ("origin", "http://gw.local:8123"),
        ("origin", "https://foreign.invalid"),
        ("user-agent", "Mozilla/5.0"),
        ("sec-fetch-mode", "websocket"),
    ] {
        let mut request = custom();
        request.headers_mut().insert(header, value.parse().unwrap());
        assert!(
            matches!(within(connect_async(request)).await, Err(Error::Http(r)) if r.status()==403)
        );
    }
    let (mut socket, reply) = within(connect_async(custom())).await.unwrap();
    assert_eq!(reply.status(), 101);
    assert!(
        warm(&mut socket, "custom host", None)
            .await
            .starts_with("resp_")
    );
}

#[tokio::test]
async fn refused_handshakes_are_json() {
    let f = Fixture::start().await;
    for (case, status, kind) in [
        ("malformed", 400, "invalid_request_error"),
        ("foreign", 403, "permission_error"),
        ("drain", 503, "api_error"),
    ] {
        let mut request = f.url.as_str().into_client_request().unwrap();
        match case {
            "foreign" => {
                request
                    .headers_mut()
                    .insert("origin", "http://localhost:1".parse().unwrap());
            }
            "malformed" => {
                request
                    .headers_mut()
                    .insert("sec-websocket-version", "12".parse().unwrap());
            }
            _ => f.sockets.drain(),
        }
        let Err(Error::Http(r)) = within(connect_async(request)).await else {
            panic!("expected rejection")
        };
        assert_eq!(r.status(), status);
        assert_eq!(r.headers()["content-type"], "application/json");
        let v: Value = serde_json::from_slice(r.body().as_ref().unwrap()).unwrap();
        assert_eq!(v["error"]["type"], kind);
    }
}

#[tokio::test]
async fn guards_message_limits_and_last_two_warmups() {
    let f = Fixture::start().await;
    let mut req = f.url.as_str().into_client_request().unwrap();
    req.headers_mut()
        .insert("origin", "http://localhost:1".parse().unwrap());
    assert!(matches!(within(connect_async(req)).await,Err(Error::Http(r)) if r.status()==403));
    let mut ws = f.connect().await;
    for (v, code) in [
        (json!({"type":"echo"}), "unsupported_message"),
        (json!({"type":"response.create","input":7}), "invalid_value"),
    ] {
        send(&mut ws, v).await;
        assert_eq!(next(&mut ws).await["error"]["code"], code);
    }
    send(
        &mut ws,
        json!({"type":"response.interrupt","response_id":"x"}),
    )
    .await;
    assert_eq!(next(&mut ws).await["type"], "response.interrupt.failed");
    let a = warm(&mut ws, "a", None).await;
    let b = warm(&mut ws, "b", Some(&a)).await;
    warm(&mut ws, "c", Some(&b)).await;
    send(&mut ws, turn("no", Some(&a))).await;
    assert_eq!(next(&mut ws).await["status"], 400);
    warm(&mut ws, "ok", Some(&b)).await;
    ws.send(Message::Binary(Bytes::from_static(b"no")))
        .await
        .unwrap();
    assert_eq!(close_code(&mut ws).await, 1003);
    let mut large = f.connect().await;
    let mut header = vec![0x81, 0xff];
    header.extend_from_slice(&((512_u64 << 20) + 1).to_be_bytes());
    header.extend_from_slice(&[1, 2, 3, 4]);
    large.get_mut().write_all(&header).await.unwrap();
    assert_eq!(close_code(&mut large).await, 1009);
}

#[tokio::test]
async fn chat_done_finishes_without_eof_and_queued_turns_stay_in_order() {
    let mut f = Fixture::start().await;
    let mut ws = f.connect().await;
    let mut req = turn("one", None);
    req["model"] = "c/m".into();
    send(&mut ws, req).await;
    let (_, _, reply) = f.call().await;
    send(&mut ws, turn("two", None)).await;
    let (r, up) = sse(frame(
        json!({"choices":[{"delta":{"content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":9,"completion_tokens":4}}),
    ) + "data: [DONE]\n\n");
    reply.send(r).unwrap();
    let mut text = String::new();
    let mut end = false;
    for _ in 0..24 {
        let e = next(&mut ws).await;
        if e["type"] == "response.output_text.delta" {
            text += e["delta"].as_str().unwrap();
        }
        if e["type"] == "response.completed" {
            assert_eq!(e["response"]["usage"]["input_tokens"], 9);
            assert_eq!(e["response"]["usage"]["output_tokens"], 4);
            end = true;
            break;
        }
    }
    assert!(end);
    assert_eq!(text, "hello");
    within(up.closed()).await;
    let (_, q, reply) = f.call().await;
    assert_eq!(q["input"][0]["content"], "two");
    let raw = r#"{"id":"full","object":"response","status":"completed","output":[{"type":"function_call","arguments":"{}"}]}"#;
    reply
        .send(
            Response::builder()
                .header("content-type", "application/json")
                .body(Body::from(raw))
                .unwrap(),
        )
        .unwrap();
    for kind in [
        "response.created",
        "response.output_item.done",
        "response.completed",
    ] {
        assert_eq!(next(&mut ws).await["type"], kind);
    }
}

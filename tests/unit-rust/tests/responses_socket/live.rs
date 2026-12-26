//! Change the listener policy and the on-disk key while the same socket is open.
use super::*;
use axum::{
    extract::{ConnectInfo, Request},
    middleware::{self, Next},
};
use moepie_core::{
    access::{AccountRef, Accounts, Edit, Issue, KeyStore, MIN_TTL, NewKey},
    budget::Limit,
    clock::{Clock, Timestamp},
    gateway_settings::GatewaySettings,
    usage::{Ledger, SqliteLedger},
};
use moepie_gateway::{
    Gateway, Services,
    body::{
        Reader,
        room::{Room, THRESHOLD},
    },
    guard::{
        Guard, Policy,
        allow::{Destination, Wsl, WslKey},
    },
    live::Frame,
};
use moepie_unit_tests::TestSandbox;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

const KEY: &str = "test-socket-credential";
struct Manual(Mutex<Timestamp>);
impl Clock for Manual {
    fn now(&self) -> Timestamp {
        *self.0.lock().unwrap()
    }
}
struct Live {
    gateway: Gateway,
    home: TestSandbox,
    server: Fixture,
    update: watch::Sender<Guard>,
    room: Arc<Room>,
    clock: Arc<Manual>,
    keys: KeyStore,
    id: String,
}

async fn guest(mut request: Request, next: Next) -> Response {
    let peer = &mut request
        .extensions_mut()
        .get_mut::<ConnectInfo<SocketAddr>>()
        .unwrap()
        .0;
    assert!(peer.ip().is_loopback());
    peer.set_ip("172.17.38.240".parse().unwrap());
    request
        .extensions_mut()
        .insert(Destination("172.17.32.1".parse().unwrap()));
    next.run(request).await
}
fn policy(shared: bool, allow: &str) -> Policy {
    let settings = GatewaySettings {
        lan: shared,
        ..Default::default()
    };
    let mut policy = Policy::new(Some(&settings), allow);
    policy.agents.ids.push(("demo".into(), "codex".into()));
    policy
}
impl Live {
    async fn open(limit: usize, ledger: bool) -> Self {
        let home = TestSandbox::new();
        let keys = KeyStore::create(&home.path("keys.json")).unwrap();
        let id = keys.add("socket", NewKey::Custom(KEY)).unwrap().key.id;
        let clock = Arc::new(Manual(Mutex::new("2026-01-05T12:00:00Z".parse().unwrap())));
        let room = Room::new(THRESHOLD, 12 * THRESHOLD);
        let (update, guard) = watch::channel(Guard {
            policy: Arc::new(policy(true, "")),
            keys: keys.clone(),
            clock: clock.clone(),
            throttle: Arc::default(),
        });
        let mut gateway = None;
        let server = Fixture::routed(async |config, sockets| {
            let mut frame = Frame::explicit(config);
            let generation = Arc::get_mut(&mut frame.generation).unwrap();
            Arc::make_mut(&mut generation.settings)
                .preferences
                .disabled_models
                .push("r/disabled".into());
            let source = Arc::new(frame);
            let services = if ledger {
                Services::open(home.home(), source.clone(), clock.clone())
                    .await
                    .unwrap()
            } else {
                Services::memory(clock.clone())
            };
            let g = Gateway::listen(
                move || source.clone(),
                sockets,
                reqwest::Client::builder().no_proxy().build().unwrap(),
                services,
            );
            gateway = Some(g.clone());
            moepie_gateway::guarded_routes(
                g,
                Reader::new(room.clone(), limit),
                Router::new(),
                guard,
            )
            .layer(middleware::from_fn(guest))
        })
        .await;
        Self {
            gateway: gateway.unwrap(),
            home,
            server,
            update,
            room,
            clock,
            keys,
            id,
        }
    }
    async fn start() -> Self {
        Self::open(4 * THRESHOLD, false).await
    }
    async fn connect(&self, key: &str) -> Socket {
        let url = self
            .server
            .url
            .replace("/responses", "/agent/demo/v1/responses");
        let mut req = url.into_client_request().unwrap();
        for (name, value) in [
            ("x-api-key", key),
            ("x-moepie-trail", "hop1,hop2"),
            ("session_id", "stable"),
        ] {
            req.headers_mut().insert(name, value.parse().unwrap());
        }
        within(connect_async(req)).await.unwrap().0
    }
    fn publish(&self, policy: Policy) {
        self.update.send_modify(|g| g.policy = Arc::new(policy));
    }
    fn edit(&self, change: Edit) {
        self.keys
            .edit(
                &self.id,
                &self.keys.list().unwrap().revision,
                change,
                self.clock.now(),
            )
            .unwrap();
    }
    async fn called(&mut self, ws: &mut Socket) -> Value {
        let (headers, body, reply) = tokio::select! {
            call = self.server.call() => call,
            early = next(ws) => panic!("provider was not called: {early}"),
        };
        assert!(!headers.contains_key("x-api-key"));
        assert!(!headers.contains_key("x-moepie-trail"));
        reply
            .send(sse(created("served") + &complete("served")).0)
            .unwrap();
        assert_eq!(next(ws).await["type"], "response.created");
        assert_eq!(next(ws).await["type"], "response.completed");
        body
    }
    async fn allowed(&mut self, ws: &mut Socket) {
        send(ws, turn("allowed", None)).await;
        assert_eq!(self.called(ws).await["model"], "m");
    }
    async fn resume(&mut self, ws: &mut Socket, id: &str, first: &str) {
        send(ws, turn("continued", Some(id))).await;
        let body = self.called(ws).await;
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 2);
        assert_eq!(input[0]["content"], first);
        assert_eq!(input[1]["content"], "continued");
    }
    async fn rejected(&mut self, ws: &mut Socket, status: u16) -> Value {
        send(ws, turn("denied", None)).await;
        let response = tokio::select! {
            value = next(ws) => value,
            _ = self.server.calls.recv() => panic!("denied turn reached the provider"),
        };
        assert_eq!(response["type"], "error");
        assert_eq!(response["status"], status, "{response}");
        assert!(!response.to_string().contains(KEY));
        response
    }
}

#[tokio::test]
async fn revoked_then_restored_on_the_same_socket() {
    let mut live = Live::start().await;
    let mut ws = live.connect(KEY).await;
    live.allowed(&mut ws).await;
    live.edit(Edit::Enabled(false));
    assert_eq!(
        live.rejected(&mut ws, 401).await["error"]["type"],
        "authentication_error"
    );
    live.edit(Edit::Enabled(true));
    live.resume(&mut ws, "served", "allowed").await;
    live.edit(Edit::Remove);
    live.rejected(&mut ws, 401).await;
}

#[tokio::test]
async fn a_queued_frame_uses_the_policy_at_dispatch() {
    let mut live = Live::start().await;
    let mut ws = live.connect(KEY).await;
    send(&mut ws, turn("first", None)).await;
    let (_, _, reply) = live.server.call().await;
    let (response, stream) = sse(created("active"));
    reply.send(response).unwrap();
    assert_eq!(next(&mut ws).await["response"]["id"], "active");
    send(&mut ws, turn("queued", None)).await;
    // The interrupt acknowledgement proves the preceding frame was queued.
    send(
        &mut ws,
        json!({"type":"response.interrupt","response_id":"unrelated"}),
    )
    .await;
    assert_eq!(next(&mut ws).await["type"], "response.interrupt.failed");
    live.edit(Edit::Enabled(false));
    stream.send(complete("active")).await.unwrap();
    assert_eq!(next(&mut ws).await["type"], "response.completed");
    assert_eq!(next(&mut ws).await["status"], 401);
    assert!(live.server.calls.is_empty());
}

#[tokio::test]
async fn deleting_a_custom_key_cannot_promote_a_guest_to_anonymous_local() {
    let mut live = Live::start().await;
    let proof = WslKey::provision(live.home.home()).unwrap();
    let mut host = policy(false, "");
    host.wsl = Some(Wsl::new(
        WslKey::load(live.home.home()).unwrap().unwrap(),
        &["172.17.32.1/20"],
        vec![],
    ));
    live.publish(host);
    let url = format!("{}?key={KEY}", live.server.url);
    let mut req = url.into_client_request().unwrap();
    req.headers_mut()
        .insert("x-api-key", proof.parse().unwrap());
    let mut ws = within(connect_async(req)).await.unwrap().0;
    live.allowed(&mut ws).await;
    live.edit(Edit::Remove);
    live.rejected(&mut ws, 401).await;
}

#[tokio::test]
async fn expires_at_the_next_turn() {
    let mut live = Live::start().await;
    let issued = live
        .keys
        .issue(
            None,
            Issue {
                ttl: MIN_TTL,
                ..Default::default()
            },
            live.clock.now(),
        )
        .unwrap();
    let mut ws = live.connect(issued.secret()).await;
    live.allowed(&mut ws).await;
    *live.clock.0.lock().unwrap() = issued.key.expires.unwrap();
    live.rejected(&mut ws, 401).await;
}

#[tokio::test]
async fn narrower_model_scope_applies_immediately() {
    let mut live = Live::start().await;
    let mut ws = live.connect(KEY).await;
    live.allowed(&mut ws).await;
    live.edit(Edit::Models(vec!["r/other".into()]));
    let denied = live.rejected(&mut ws, 403).await;
    assert_eq!(denied["error"]["message"], "no permitted route available");
    live.edit(Edit::Models(vec!["r/m".into()]));
    live.resume(&mut ws, "served", "allowed").await;
}

#[tokio::test]
async fn sharing_is_rechecked_even_on_a_warmup() {
    let mut live = Live::start().await;
    let mut ws = live.connect(KEY).await;
    live.publish(policy(false, ""));
    send(
        &mut ws,
        json!({"type":"response.create","generate":false,"input":[]}),
    )
    .await;
    assert_eq!(next(&mut ws).await["status"], 403);
    live.rejected(&mut ws, 403).await;
    live.publish(policy(true, ""));
    live.allowed(&mut ws).await;
}

#[tokio::test]
async fn narrowed_list_rejects_even_the_original_peer() {
    let mut live = Live::start().await;
    let mut ws = live.connect(KEY).await;
    live.publish(policy(true, "192.0.2.1"));
    live.rejected(&mut ws, 403).await;
    live.publish(policy(true, "172.17.32.0/20"));
    live.allowed(&mut ws).await;
}

#[tokio::test]
async fn guest_proof_must_still_match_the_destination() {
    let mut live = Live::start().await;
    let dir = live.home.home();
    let proof = WslKey::provision(dir).unwrap();
    let guest = |network| {
        let mut policy = policy(false, "");
        policy.wsl = Some(Wsl::new(
            WslKey::load(dir).unwrap().unwrap(),
            &[network],
            vec![],
        ));
        policy
    };
    live.publish(guest("172.17.32.1/20"));
    let mut ws = live.connect(&proof).await;
    let changed = guest("172.17.32.2/20");
    live.allowed(&mut ws).await;
    live.publish(changed);
    live.rejected(&mut ws, 403).await;
}

#[tokio::test]
async fn missed_turns_charge_the_listener_but_never_lock_out_another_valid_socket() {
    let mut live = Live::start().await;
    let other = live.keys.add("other", NewKey::Generated).unwrap();
    let mut ws = live.connect(KEY).await;
    let mut good = live.connect(other.secret()).await;
    live.edit(Edit::Enabled(false));
    let bucket = live.update.borrow().throttle.clone();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let stalled = tokio::task::spawn_blocking(move || gate.recv_timeout(Duration::from_secs(15)));
    tokio::time::pause();
    let now = tokio::time::Instant::now();
    for _ in 0..49 {
        assert_eq!(bucket.failed(now), None);
    }
    tokio::select! {
        _ = stalled => panic!("socket stalled"),
        () = async {
            live.rejected(&mut ws,401).await;
            let busy = live.rejected(&mut ws,429).await;
            assert_eq!(busy["headers"]["retry-after"],"2");
            live.allowed(&mut good).await;
            live.allowed(&mut good).await;
        } => (),
    }
    assert_eq!(now.elapsed(), Duration::ZERO);
    tokio::time::resume();
    drop(release);
}

#[tokio::test]
async fn repair_is_the_same_for_fresh_and_held_input() {
    let mut live = Live::start().await;
    let mut ws = live.connect(KEY).await;
    let raw = r#"{"type":"response.create","input":"a\ud800","model":"r/m","generate":false}"#;
    ws.send(Message::text(raw)).await.unwrap();
    assert_eq!(next(&mut ws).await["type"], "response.created");
    let id = next(&mut ws).await["response"]["id"].clone();
    let current = format!(
        r#"{{"type":"response.create","model":"r/m","input":"b\udfff","previous_response_id":{id}}}"#
    );
    ws.send(Message::text(current)).await.unwrap();
    let body = live.called(&mut ws).await;
    assert_eq!(body["input"][0]["content"], "a�");
    assert_eq!(body["input"][1]["content"], "b�");
}

#[tokio::test]
async fn expanded_history_counts_against_the_reader_limit() {
    let mut live = Live::open(1024, false).await;
    let mut ws = live.connect(KEY).await;
    let id = warm(&mut ws, &"a".repeat(700), None).await;
    let mut q = turn(&"b".repeat(700), Some(&id));
    for generate in [true, false] {
        q["generate"] = generate.into();
        send(&mut ws, q.clone()).await;
        let error = next(&mut ws).await;
        assert_eq!(error["status"], 413);
        assert_eq!(error["error"]["type"], "request_too_large");
        assert!(live.server.calls.is_empty());
        assert_eq!(live.room.usage(), (0, 0, 0));
    }
    live.resume(&mut ws, &id, &"a".repeat(700)).await;
}

#[tokio::test]
async fn exact_socket_limit_admits_the_last_byte() {
    let q = turn("exact", None);
    let bytes = serde_json::to_vec(&q).unwrap();
    let input = moepie_protocol::continuation::Input::parse(&bytes).unwrap();
    let size = input
        .expand(&[input.fresh().unwrap()], true, 1024)
        .unwrap()
        .len();
    let mut live = Live::open(size, false).await;
    let mut ws = live.connect(KEY).await;
    send(&mut ws, q).await;
    assert_eq!(live.called(&mut ws).await["input"][0]["content"], "exact");
    send(&mut ws, turn("exact!", None)).await;
    assert_eq!(next(&mut ws).await["status"], 413);
}

#[tokio::test]
async fn warmups_reject_disabled_models() {
    let live = Live::start().await;
    let mut ws = live.connect(KEY).await;
    for generate in [Value::Null, Value::Bool(false)] {
        let mut q = turn("warm", None);
        q["generate"] = generate;
        q["model"] = "r/disabled".into();
        send(&mut ws, q).await;
        let error = next(&mut ws).await;
        assert_eq!(error["status"], 403);
        assert_eq!(
            error["error"]["message"],
            "model disabled in gateway settings"
        );
        assert!(live.server.calls.is_empty());
    }
}

#[tokio::test]
async fn warmups_skip_admission_even_with_a_full_room() {
    let live = Live::start().await;
    let mut ws = live.connect(KEY).await;
    let _lease = live.room.take(THRESHOLD).await.unwrap();
    for generate in [Value::Null, Value::Bool(false)] {
        let mut q = turn(&"w".repeat(THRESHOLD), None);
        q["generate"] = generate;
        send(&mut ws, q).await;
        tokio::select! {
            event=next(&mut ws)=>assert_eq!(event["type"],"response.created"),
            ()=async {while live.room.usage().2==0 {tokio::task::yield_now().await;}}=>panic!("warmup queued"),
        }
        assert_eq!(next(&mut ws).await["type"], "response.completed");
        assert_eq!(live.room.usage(), (THRESHOLD, 0, 0));
        assert!(live.server.calls.is_empty());
    }
}

#[tokio::test]
async fn account_scope_is_refreshed_without_a_new_handshake() {
    let mut live = Live::start().await;
    let mut ws = live.connect(KEY).await;
    let only = Accounts::resolve(
        &["r/other".into()],
        &[AccountRef {
            provider: "r",
            id: "other",
            label: "other",
        }],
    )
    .unwrap();
    live.edit(Edit::Accounts(only));
    live.rejected(&mut ws, 403).await;
    live.edit(Edit::Accounts(Accounts::default()));
    live.allowed(&mut ws).await;
}

#[tokio::test]
async fn a_new_token_limit_and_the_original_session_reach_the_ledger() {
    let mut live = Live::open(4 * THRESHOLD, true).await;
    let mut ws = live.connect(KEY).await;
    let mut remapped = policy(true, "");
    remapped.agents.ids.clear();
    live.publish(remapped);
    live.edit(Edit::Limit(
        None,
        Limit {
            tokens: 10,
            ..Default::default()
        },
    ));
    send(&mut ws, turn("charged", None)).await;
    let (_, _, reply) = live.server.call().await;
    let last = frame(
        json!({"type":"response.completed","response":{"id":"one","status":"completed","object":"response","output":[],"usage":{"input_tokens":7,"output_tokens":3,"total_tokens":10}}}),
    );
    reply.send(sse(created("one") + &last).0).unwrap();
    assert_eq!(next(&mut ws).await["type"], "response.created");
    assert_eq!(next(&mut ws).await["type"], "response.completed");
    live.rejected(&mut ws, 429).await;
    drop(ws);
    within(live.server.sockets.empty()).await;
    live.gateway.services().shutdown().await.unwrap();
    let book = SqliteLedger::open(live.home.home()).unwrap();
    let rows = book
        .requests(&Default::default(), &Default::default())
        .unwrap()
        .items;
    let row = &rows
        .iter()
        .find(|r| r.record.provider == "r")
        .unwrap()
        .record;
    assert_eq!((row.input, row.output), (7, 3));
    assert_eq!(row.agent, "codex");
    assert_eq!(row.session, "stable");
    assert_eq!(row.caller_key_id, live.id);
    book.close().unwrap();
}

#[tokio::test]
async fn active_turn_holds_the_expanded_body_through_stream_disconnect() {
    let mut live = Live::start().await;
    let mut ws = live.connect(KEY).await;
    let id = warm(&mut ws, &"x".repeat(THRESHOLD), None).await;
    send(&mut ws, turn("more", Some(&id))).await;
    let (_, _, reply) = live.server.call().await;
    let (response, sender) = sse(created("active"));
    reply.send(response).unwrap();
    assert_eq!(next(&mut ws).await["response"]["id"], "active");
    let (held, allocated, waiting) = live.room.usage();
    assert!(held > THRESHOLD);
    assert_eq!(allocated, held);
    assert_eq!(waiting, 0);
    drop(ws);
    within(live.server.sockets.empty()).await;
    within(sender.closed()).await;
    assert_eq!(live.room.usage(), (0, 0, 0));
}

#[tokio::test]
async fn queued_turn_releases_expanded_room_on_disconnect() {
    let live = Live::start().await;
    let mut ws = live.connect(KEY).await;
    let id = warm(&mut ws, &"a".repeat(THRESHOLD), None).await;
    let lease = live.room.take(THRESHOLD).await.unwrap();
    send(&mut ws, turn("tiny", Some(&id))).await;
    within(async {
        while live.room.usage().2 != 1 {
            assert!(
                live.server.calls.is_empty(),
                "turn bypassed the shared room"
            );
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(live.room.usage(), (THRESHOLD, 0, 1));
    drop(ws);
    within(live.server.sockets.empty()).await;
    assert_eq!(live.room.usage(), (THRESHOLD, 0, 0));
    drop(lease);
    assert_eq!(live.room.usage(), (0, 0, 0));
}

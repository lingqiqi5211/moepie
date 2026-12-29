use super::accounts::{put, row, setup};
use moepie_core::{
    accounts::claude::{self, Claude, Cli, Location, Purpose},
    clock::SystemClock,
    gateway_settings::{GatewaySettings, Inputs},
    proc::Command,
    providers::{ProviderFile, ProviderSettings, ProviderStore},
    routes::groups::GroupFile,
    usage::{Filter, Ledger, Page, SqliteLedger},
};
use moepie_gateway::claude_bridge::{Host, Invocation, Mode, StartError};
use moepie_protocol::{
    Protocol,
    ir::{Content, Event, Stop, Usage},
    reply::{ReplyMeta, Translation},
};
use moepie_server::{Running, live::Runtime, refresh::Workers};
use serde_json::json;
use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const MODEL: &str = "claude-sonnet-4-6";
const LIMIT: Duration = Duration::from_secs(10);

type Work<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

struct Fake {
    claude: Claude,
    stopped: AtomicBool,
    interactive: AtomicBool,
    full_once: AtomicBool,
    attempts: Mutex<Vec<Mode>>,
    launched: Mutex<Vec<Mode>>,
}

impl Host for Fake {
    fn available(&self) -> bool {
        !self.stopped.load(Ordering::Acquire)
    }

    fn start(&self, call: Invocation) -> Work<'_, Result<reqwest::Response, StartError>> {
        Box::pin(async move {
            self.attempts.lock().unwrap().push(call.mode);
            if self.full_once.swap(false, Ordering::AcqRel) {
                assert_eq!(call.runs_most, 1);
                return Err(StartError::Full);
            }
            if call.mode == Mode::Interactive && !self.interactive.load(Ordering::Acquire) {
                return Err(StartError::InteractiveUnavailable(
                    "could not open the synthetic terminal",
                ));
            }
            assert_eq!(call.account.provider, "claude");
            assert!(matches!(call.account.id.as_str(), "a" | "b"));
            assert_eq!(call.model, MODEL);
            assert_eq!(call.request.format.is_some(), call.mode == Mode::Print);
            assert!(
                matches!(&call.request.turns[0].parts[0].content, Content::Text(text) if text == "synthetic request")
            );
            let run = self
                .claude
                .prepare_run(&call.account, Purpose::Reply)
                .await
                .unwrap();
            assert_eq!(run.user(), call.user);
            let proxy = call.proxy.resolve(&run).await.unwrap();
            let command = Command::new("/bin/sh")
                .env_clear()
                .args(["-c", "test -f \"$CLAUDE_CONFIG_DIR/.credentials.json\" && printf 'synthetic response'"])
                .current_dir(run.directory());
            self.launched.lock().unwrap().push(call.mode);
            let out = proxy.apply(run.apply(command)).output(LIMIT).await.unwrap();
            assert!(out.status.success());
            proxy.close().await;
            run.finish(false).await.unwrap();
            let mut reply = Translation::new(
                Protocol::Messages,
                Protocol::Messages,
                ReplyMeta::new(MODEL, "msg_synthetic", 0),
                call.stream,
            );
            let mut bytes = Vec::new();
            reply
                .write_events(
                    vec![
                        Event::Start("msg_synthetic".into()),
                        Event::Usage(Usage {
                            input: Some(11),
                            cache_read: Some(4),
                            cache_write: Some(2),
                            ..Default::default()
                        }),
                        Event::Text(String::from_utf8(out.stdout).unwrap()),
                        Event::Usage(Usage {
                            output: Some(3),
                            ..Default::default()
                        }),
                        Event::Usage(Usage {
                            output: Some(3),
                            ..Default::default()
                        }),
                        Event::Stop(Stop::End),
                        Event::Complete,
                    ],
                    &mut bytes,
                )
                .unwrap();
            Ok(axum::http::Response::builder()
                .header(
                    "content-type",
                    if call.stream {
                        "text/event-stream"
                    } else {
                        "application/json"
                    },
                )
                .body(reqwest::Body::from(bytes))
                .unwrap()
                .into())
        })
    }

    fn shutdown(&self) -> Work<'_, ()> {
        Box::pin(async { self.stopped.store(true, Ordering::Release) })
    }
}

#[tokio::test]
async fn bridge_uses_the_admitted_account_and_reopens_usage_after_stream_and_whole() {
    model_requests(GatewaySettings::default(), true, Mode::Interactive).await;
}

#[tokio::test]
async fn bridge_with_print_enabled_runs_print_even_without_an_interactive_terminal() {
    model_requests(
        GatewaySettings {
            claude_print_mode: true,
            ..Default::default()
        },
        false,
        Mode::Print,
    )
    .await;
}

#[tokio::test]
async fn bridge_without_an_interactive_terminal_reports_why_without_printing() {
    model_requests(GatewaySettings::default(), false, Mode::Interactive).await;
}

#[tokio::test]
async fn bridge_full_process_room_is_503_and_leaves_the_seat_available() {
    let settings = GatewaySettings {
        claude_runs_most: 1,
        ..Default::default()
    };
    model_requests(settings, true, Mode::Interactive).await;
}

async fn model_requests(settings: GatewaySettings, interactive: bool, expected: Mode) {
    let full = settings.claude_runs_most == 1;
    let (temp, _) = setup();
    let root = temp.path();
    Inputs::initialize(root, settings).unwrap();
    let seats = if full {
        json!([row("a"), row("b")])
    } else {
        json!([row("a")])
    };
    put(root.join("logins.json"), &seats);
    let mut provider = claude::provider();
    provider.models.push(MODEL.into());
    provider.proxy = Some("direct".into());
    let providers = ProviderFile::open(&root.join("v2/providers.json")).unwrap();
    providers.insert(provider).unwrap();
    let relay = if full {
        Some(keyed_fallback(root, &providers).await)
    } else {
        None
    };
    let cli = Cli {
        root: root.into(),
        executable: root.join("unused"),
        opener: root.join("unused"),
        security: None,
        loopback: false,
    };
    let home = Location::home(root, Some(&root.join("home")), None).unwrap();
    let rt = Arc::new(
        Runtime::with_local_accounts(root, Arc::new(SystemClock), None, home, cli).unwrap(),
    );
    let fake = Arc::new(Fake {
        claude: rt.claude_accounts().unwrap().clone(),
        stopped: AtomicBool::new(false),
        interactive: AtomicBool::new(interactive),
        full_once: AtomicBool::new(full),
        attempts: Mutex::new(Vec::new()),
        launched: Mutex::new(Vec::new()),
    });
    let metadata = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let metadata_addr = metadata.local_addr().unwrap();
    assert!(!matches!(metadata_addr.port(), 3425 | 3430));
    let metadata_url = format!("http://{metadata_addr}/disabled");
    let running =
        Running::with_claude_host(rt, Default::default(), None, Some(fake.clone()), move |r| {
            Workers::with_metadata(r, metadata_url)
        })
        .await
        .unwrap();
    let app = moepie_gateway::routes(running.gateway.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    assert!(!matches!(address.port(), 3425 | 3430));
    let url = format!("http://{address}/v1/messages");
    let (stop, exit) = tokio::sync::oneshot::channel();
    let gateway = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(async {
            let _ = exit.await;
        })
        .await
        .unwrap();
    });
    let requester = reqwest::Client::builder()
        .no_proxy()
        .timeout(LIMIT)
        .build()
        .unwrap();
    let refused = expected == Mode::Interactive && !interactive;
    if refused {
        interactive_input_errors(&requester, &url).await;
        assert!(fake.attempts.lock().unwrap().is_empty());
        assert!(fake.launched.lock().unwrap().is_empty());
        let (status, text) = model_request(&requester, &url, expected, false).await;
        assert_eq!(status, reqwest::StatusCode::SERVICE_UNAVAILABLE, "{text}");
        assert!(text.contains("claude_interactive_unavailable"), "{text}");
        assert!(
            text.contains("could not open the synthetic terminal"),
            "{text}"
        );
        assert_eq!(*fake.attempts.lock().unwrap(), [Mode::Interactive]);
        assert!(fake.launched.lock().unwrap().is_empty());
        // The same seat must be usable immediately when a terminal can open.
        fake.interactive.store(true, Ordering::Release);
    }
    if full {
        let (status, text) = model_request(&requester, &url, expected, false).await;
        assert_eq!(status, reqwest::StatusCode::SERVICE_UNAVAILABLE, "{text}");
        assert!(text.contains("claude_process_limit"), "{text}");
        assert!(fake.launched.lock().unwrap().is_empty());
    }
    for stream in [false, true] {
        let (status, text) = model_request(&requester, &url, expected, stream).await;
        assert!(status.is_success(), "{status}: {text}");
        assert!(text.contains("synthetic response"), "{text}");
        if stream {
            assert!(text.contains("message_stop"), "{text}");
        }
    }
    if let Some((stop_relay, relay)) = relay {
        fake.full_once.store(true, Ordering::Release);
        let response = requester
            .post(&url)
            .json(&json!({
                "model":"group/budget-fallback", "max_tokens":30,
                "messages":[{"role":"user","content":"synthetic request"}]
            }))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, reqwest::StatusCode::OK, "{text}");
        assert!(text.contains("answered by keyed relay"), "{text}");
        stop_relay.send(()).unwrap();
        tokio::time::timeout(LIMIT, relay).await.unwrap().unwrap();
    }
    stop.send(()).unwrap();
    tokio::time::timeout(LIMIT, gateway).await.unwrap().unwrap();
    running.shutdown().await.unwrap();
    assert!(fake.stopped.load(Ordering::Acquire));
    let attempts = fake.attempts.lock().unwrap();
    let launched = fake.launched.lock().unwrap();
    let failures = usize::from(refused || full);
    assert_eq!(*attempts, vec![expected; 2 + failures + usize::from(full)]);
    assert_eq!(*launched, [expected; 2]);
    let ledger = SqliteLedger::open(&root.join("v2")).unwrap();
    let rows = ledger
        .requests(&Filter::default(), &Page::default())
        .unwrap();
    let mut successful = 0;
    let mut unavailable = 0;
    let mut relayed = 0;
    for row in rows.items {
        let record = row.record;
        if record.provider == "keyed-fallback" {
            relayed += 1;
            assert_eq!((record.status, record.tries), (200, 2));
            assert_eq!((record.input, record.output), (9, 4));
            continue;
        }
        if record.status == 400 {
            assert_eq!(record.tries, 0);
            continue;
        }
        assert_eq!(record.provider, "claude");
        assert!(
            record.provider_account == "me@example.invalid"
                || full && record.provider_account == "me@example.invalid · b"
        );
        assert_eq!(record.tries, 1);
        let tokens = (
            record.input,
            record.output,
            record.cache_read,
            record.cache_write,
        );
        match record.status {
            200 => {
                successful += 1;
                assert_eq!(tokens, (5, 3, 4, 2));
            }
            503 => {
                unavailable += 1;
                assert_eq!(tokens, (0, 0, 0, 0));
            }
            status => panic!("unexpected ledger status {status}"),
        }
    }
    assert_eq!(successful, 2);
    assert_eq!(unavailable, failures);
    assert_eq!(relayed, usize::from(full));
    ledger.close().unwrap();
}

pub(super) async fn keyed_fallback(
    root: &std::path::Path,
    providers: &ProviderFile,
) -> (
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    assert!(!matches!(address.port(), 3425 | 3430));
    let mut keyed = ProviderSettings::new("keyed-fallback");
    keyed.endpoints.anthropic = Some(format!("http://{address}"));
    keyed.proxy = Some("direct".into());
    keyed.models.push(MODEL.into());
    keyed.add_key("synthetic-keyed-fallback", None).unwrap();
    providers.insert(keyed).unwrap();
    let groups = GroupFile::open(&root.join("v2/groups.json")).unwrap();
    let config = serde_json::from_value(json!({"groups":[{
        "id":"budget-fallback", "name":"Budget fallback", "routing":"order",
        "members":[format!("claude/{MODEL}"), format!("keyed-fallback/{MODEL}")]
    }]}))
    .unwrap();
    groups
        .replace(&groups.snapshot().revision(), config)
        .unwrap();
    let app = axum::Router::new().route(
        "/v1/messages",
        axum::routing::post(|| async {
            axum::Json(
                json!({"id":"msg_keyed", "type":"message", "role":"assistant", "model":MODEL,
            "content":[{"type":"text","text":"answered by keyed relay"}],
            "stop_reason":"end_turn", "usage":{"input_tokens":9,"output_tokens":4}}),
            )
        }),
    );
    let (stop, exit) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = exit.await;
            })
            .await
            .unwrap();
    });
    (stop, task)
}

async fn model_request(
    client: &reqwest::Client,
    url: &str,
    mode: Mode,
    stream: bool,
) -> (reqwest::StatusCode, String) {
    let mut request = json!({"model":format!("claude/{MODEL}"), "max_tokens":30, "stream":stream, "messages":[{"role":"user", "content":"synthetic request"}]});
    if mode == Mode::Print {
        request["output_config"] =
            json!({"format":{"type":"json_schema","schema":{"type":"object"}}});
    }
    let response = client
        .post(url)
        .header("anthropic-version", "2023-06-01")
        .header("x-magpie-cache-marks", "client")
        .json(&request)
        .send()
        .await
        .unwrap();
    (response.status(), response.text().await.unwrap())
}

async fn interactive_input_errors(client: &reqwest::Client, url: &str) {
    for (patch, why) in [
        (
            json!({"messages":[{"role":"user","content":[{"type":"image","source":{"type":"url","url":format!("{url}/never-fetch.png")}}]}]}),
            "images supplied by URL",
        ),
        (
            json!({"output_config":{"format":{"type":"json_schema","schema":{"type":"object"}}}}),
            "structured output format",
        ),
        (
            json!({"system":[{"type":"text","text":"rules","cache_control":{"type":"ephemeral"}}]}),
            "requested client cache marks",
        ),
        (
            json!({"cache_control":{"type":"ephemeral","ttl":"1h"}}),
            "requested client cache marks",
        ),
    ] {
        let mut body = json!({
            "model":format!("claude/{MODEL}"), "max_tokens":30,
            "messages":[{"role":"user", "content":"synthetic request"}]
        });
        body.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let received = client
            .post(url)
            .header("anthropic-version", "2023-06-01")
            .header("x-magpie-cache-marks", "client")
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = received.status();
        let error = received.text().await.unwrap();
        assert_eq!(status, reqwest::StatusCode::BAD_REQUEST, "{error}");
        assert!(error.contains(why), "expected {why:?} in {error}");
    }
}

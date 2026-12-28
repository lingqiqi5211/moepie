use super::accounts::{put, row, setup};
use moepie_core::{
    accounts::claude::{self, Claude, Cli, Location, Purpose},
    clock::SystemClock,
    gateway_settings::{GatewaySettings, Inputs},
    proc::Command,
    providers::{ProviderFile, ProviderStore},
    usage::{Filter, Ledger, Page, SqliteLedger},
};
use moepie_gateway::claude_bridge::{Host, Invocation, StartError};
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
        Arc,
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
}

impl Host for Fake {
    fn available(&self) -> bool {
        !self.stopped.load(Ordering::Acquire)
    }

    fn start(&self, call: Invocation) -> Work<'_, Result<reqwest::Response, StartError>> {
        Box::pin(async move {
            assert_eq!(call.account.provider, "claude");
            assert_eq!(call.account.id, "a");
            assert_eq!(call.model, MODEL);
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
    let (temp, _) = setup();
    let root = temp.path();
    Inputs::initialize(root, GatewaySettings::default()).unwrap();
    put(root.join("logins.json"), &json!([row("a")]));
    let mut provider = claude::provider();
    provider.models.push(MODEL.into());
    provider.proxy = Some("direct".into());
    ProviderFile::open(&root.join("v2/providers.json"))
        .unwrap()
        .insert(provider)
        .unwrap();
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
    });
    let metadata = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let metadata_url = format!("http://{}/disabled", metadata.local_addr().unwrap());
    let running =
        Running::with_claude_host(rt, Default::default(), None, Some(fake.clone()), move |r| {
            Workers::with_metadata(r, metadata_url)
        })
        .await
        .unwrap();
    let app = moepie_gateway::routes(running.gateway.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/messages", listener.local_addr().unwrap());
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
    for stream in [false, true] {
        let request = json!({"model":format!("claude/{MODEL}"), "max_tokens":30, "stream":stream, "messages":[{"role":"user", "content":"synthetic request"}]});
        let response = requester
            .post(&url)
            .header("anthropic-version", "2023-06-01")
            .json(&request)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert!(status.is_success(), "{status}: {text}");
        assert!(text.contains("synthetic response"), "{text}");
        if stream {
            assert!(text.contains("message_stop"), "{text}");
        }
    }
    stop.send(()).unwrap();
    tokio::time::timeout(LIMIT, gateway).await.unwrap().unwrap();
    running.shutdown().await.unwrap();
    assert!(fake.stopped.load(Ordering::Acquire));
    let ledger = SqliteLedger::open(&root.join("v2")).unwrap();
    let rows = ledger
        .requests(&Filter::default(), &Page::default())
        .unwrap();
    assert_eq!(rows.items.len(), 2);
    for row in rows.items {
        assert_eq!(row.record.provider, "claude");
        assert_eq!(row.record.provider_account, "me@example.invalid");
        assert_eq!(
            (
                row.record.input,
                row.record.output,
                row.record.cache_read,
                row.record.cache_write
            ),
            (5, 3, 4, 2)
        );
    }
    ledger.close().unwrap();
}

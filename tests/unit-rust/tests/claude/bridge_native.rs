use super::accounts::{put, row, setup};
use moepie_core::{
    accounts::{
        AccountKey,
        claude::{self, Cli, Location},
    },
    clock::SystemClock,
    gateway_settings::{GatewaySettings, Inputs},
    providers::{ProviderFile, ProviderStore},
    usage::{Filter, Ledger, Page, SqliteLedger},
};
use moepie_server::{Running, live::Runtime, refresh::Workers};
use serde_json::json;
use std::{
    env, fs,
    io::{self, IsTerminal, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const MODEL: &str = "claude-sonnet-4-6";
const WAIT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy)]
enum Scenario {
    Print,
    Interactive,
    LoginPrompt,
}

#[tokio::test]
async fn native_print_supplies_the_leased_account_and_records_the_cli_reply() {
    native_requests(Scenario::Print).await;
}

#[tokio::test]
async fn native_interactive_uses_the_pty_and_only_this_turns_transcript() {
    native_requests(Scenario::Interactive).await;
}

#[tokio::test]
async fn native_interactive_reports_login_without_launching_print() {
    native_requests(Scenario::LoginPrompt).await;
}

#[tokio::test]
async fn local_probe_uses_a_claude_lease_and_the_gateway_ledger_without_a_listener() {
    let (temp, _) = setup();
    let root = temp.path();
    Inputs::initialize(
        root,
        GatewaySettings {
            claude_print_mode: true,
            ..Default::default()
        },
    )
    .unwrap();
    put(root.join("logins.json"), &json!([row("a")]));
    let providers = ProviderFile::open(&root.join("v2/providers.json")).unwrap();
    let mut claude = claude::provider();
    claude.models.push(MODEL.into());
    claude.proxy = Some("direct".into());
    providers.insert(claude).unwrap();
    let unused = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = unused.local_addr().unwrap();
    assert!(!matches!(address.port(), 3425 | 3430));
    let mut keyed = moepie_core::providers::ProviderSettings::new("keyed");
    keyed.endpoints.anthropic = Some(format!("http://{address}"));
    keyed.models.push(MODEL.into());
    keyed.add_key("synthetic-key-never-used", None).unwrap();
    providers.insert(keyed).unwrap();
    let program = root.join("synthetic-probe");
    script(
        &program,
        &PRINT.replace("synthetic-native-input", "Reply with OK."),
    );
    let home = Location::home(root, Some(&root.join("home")), None).unwrap();
    let cli = Cli {
        root: root.into(),
        executable: program,
        opener: root.join("unused"),
        security: None,
        loopback: false,
    };
    let runtime = Arc::new(
        Runtime::with_local_accounts(root, Arc::new(SystemClock), None, home, cli).unwrap(),
    );
    let accounts = runtime.claude_accounts().unwrap().clone();
    let running = Running::for_claude_probe(runtime).await.unwrap();
    assert!(running.sign_in.is_none());
    let rows = tokio::time::timeout(
        WAIT,
        running
            .gateway
            .probe_claude(&[format!("keyed/{MODEL}"), format!("claude/{MODEL}")]),
    )
    .await
    .unwrap();
    assert_eq!(rows[0].status, Some(400));
    assert_eq!(
        (rows[1].model.as_str(), rows[1].status, rows[1].available),
        (MODEL, Some(200), true)
    );
    running.shutdown().await.unwrap();
    assert!(matches!(
        futures_util::poll!(Box::pin(unused.accept())),
        std::task::Poll::Pending
    ));
    let reading = accounts
        .kept(&AccountKey {
            provider: "claude".into(),
            id: "a".into(),
        })
        .unwrap();
    assert_eq!(reading.windows[0].used, 40.0);
    let ledger = SqliteLedger::open(&root.join("v2")).unwrap();
    let rows = ledger
        .requests(&Filter::default(), &Page::default())
        .unwrap()
        .items;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].record.provider_account, "me@example.invalid");
    assert_eq!((rows[0].record.input, rows[0].record.output), (7, 3));
    ledger.close().unwrap();
}

async fn native_requests(scenario: Scenario) {
    let (temp, _) = setup();
    let root = temp.path();
    Inputs::initialize(
        root,
        GatewaySettings {
            claude_print_mode: matches!(scenario, Scenario::Print),
            ..Default::default()
        },
    )
    .unwrap();
    put(root.join("logins.json"), &json!([row("a")]));
    let mut provider = claude::provider();
    provider.models.push(MODEL.into());
    provider.proxy = Some("direct".into());
    ProviderFile::open(&root.join("v2/providers.json"))
        .unwrap()
        .insert(provider)
        .unwrap();
    let program = root.join("synthetic-claude");
    let helper = root.join("synthetic-terminal-helper");
    if matches!(scenario, Scenario::Print) {
        script(&program, PRINT);
    } else {
        terminal_program(root, &program, &helper, scenario);
    }
    let cli = Cli {
        root: root.into(),
        executable: program,
        opener: helper,
        security: None,
        loopback: false,
    };
    let home = Location::home(root, Some(&root.join("home")), None).unwrap();
    let runtime = Arc::new(
        Runtime::with_local_accounts(root, Arc::new(SystemClock), None, home, cli).unwrap(),
    );
    let accounts = runtime.claude_accounts().unwrap().clone();
    let metadata = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let metadata_addr = metadata.local_addr().unwrap();
    assert!(!matches!(metadata_addr.port(), 3425 | 3430));
    let metadata_url = format!("http://{metadata_addr}/disabled");
    let running = Running::with_host(runtime, Default::default(), None, move |r| {
        Workers::with_metadata(r, metadata_url)
    })
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    assert!(!matches!(address.port(), 3425 | 3430));
    let app = moepie_gateway::routes(running.gateway.clone());
    let (stop, exit) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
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
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap();
    for stream in [false, true] {
        let response = client.post(format!("http://{address}/v1/messages"))
            .header("anthropic-version", "2023-06-01")
            .json(&json!({"model":format!("claude/{MODEL}"), "max_tokens":30,"stream":stream,"messages":[{"role":"user","content":"synthetic-native-input"}]}))
            .send().await.unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        if matches!(scenario, Scenario::LoginPrompt) {
            assert_eq!(status, reqwest::StatusCode::SERVICE_UNAVAILABLE, "{body}");
            assert!(
                body.contains("requires sign-in before opening its prompt"),
                "{body}"
            );
            continue;
        }
        assert!(status.is_success(), "{status}: {body}");
        assert!(body.contains("synthetic native reply"), "{body}");
        if stream {
            assert_eq!(body.matches("event: message_stop").count(), 1, "{body}");
        }
    }
    stop.send(()).unwrap();
    tokio::time::timeout(WAIT, server).await.unwrap().unwrap();
    running.shutdown().await.unwrap();
    assert!(!root.join("print-was-launched").exists());
    let reading = accounts.kept(&AccountKey {
        provider: "claude".into(),
        id: "a".into(),
    });
    if matches!(scenario, Scenario::Print) {
        let reading = reading.unwrap();
        assert_eq!(reading.windows.len(), 1);
        assert_eq!(reading.windows[0].used, 40.0);
    } else {
        assert!(reading.is_none());
    }
    assert!(!fs::read_dir(root.join("v2")).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("claude-reply-")
    }));
    let ledger = SqliteLedger::open(&root.join("v2")).unwrap();
    let list = ledger
        .requests(&Filter::default(), &Page::default())
        .unwrap();
    assert_eq!(list.items.len(), 2);
    for row in list.items {
        assert_eq!(row.record.provider_account, "me@example.invalid");
        assert_eq!(
            (
                row.record.input,
                row.record.output,
                row.record.cache_read,
                row.record.cache_write
            ),
            if matches!(scenario, Scenario::LoginPrompt) {
                (0, 0, 0, 0)
            } else {
                (7, 3, 4, 2)
            }
        );
    }
    ledger.close().unwrap();
}

fn script(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn terminal_program(root: &Path, program: &Path, helper: &Path, scenario: Scenario) {
    fn literal(value: &Path) -> String {
        format!("'{}'", value.to_str().unwrap().replace('\'', "'\\''"))
    }
    let exe = literal(&env::current_exe().unwrap());
    script(
        helper,
        &format!(
            r#"#!/bin/sh
set -eu
[ "$1" = --terminal-child ]
export SYNTHETIC_D2_PROGRAM="$2"
shift 2
while [ "$#" -gt 0 ]; do
  case "$1" in
    -p) exit 9;;
    --session-id) shift; export SYNTHETIC_D2_HELPER_SESSION="$1";;
  esac
  shift
done
exec {exe} --exact bridge_native::pty_helper --nocapture
"#
        ),
    );
    let marker = literal(&root.join("print-was-launched"));
    let blocked = if matches!(scenario, Scenario::LoginPrompt) {
        "1"
    } else {
        "0"
    };
    script(
        program,
        &format!(
            r#"#!/bin/sh
set -eu
while [ "$#" -gt 0 ]; do
  case "$1" in
    -p) : > {marker}; exit 9;;
    --session-id) shift; export SYNTHETIC_D2_SESSION="$1";;
  esac
  shift
done
export SYNTHETIC_D2_BLOCKED={blocked}
exec {exe} --exact bridge_native::fake_interactive --nocapture
"#
        ),
    );
}

#[test]
fn pty_helper() {
    let Some(program) = env::var_os("SYNTHETIC_D2_PROGRAM") else {
        return;
    };
    let session = env::var_os("SYNTHETIC_D2_HELPER_SESSION").unwrap();
    let args = [
        "--terminal-child".into(),
        program,
        "--session-id".into(),
        session,
    ];
    let code = moepie_core::proc::terminal_child(&args).unwrap().unwrap();
    std::process::exit(code.into());
}

#[test]
fn fake_interactive() {
    let Ok(session) = env::var("SYNTHETIC_D2_SESSION") else {
        return;
    };
    assert!(io::stdin().is_terminal());
    assert!(io::stdout().is_terminal());
    assert!(env::var_os("ANTHROPIC_API_KEY").is_none());
    if env::var("SYNTHETIC_D2_BLOCKED").unwrap() == "1" {
        print!("\x1b[2J\x1b[HChoose a login method\r\n");
        io::stdout().flush().unwrap();
        let _ = io::stdin().read(&mut [0]);
        return;
    }
    print!("\x1b[2J\x1b[H────────\r\n❯\r\n────────\r\n");
    io::stdout().flush().unwrap();
    let mut stdin = io::stdin().lock();
    let mut input = Vec::new();
    loop {
        assert!(input.len() < 4096);
        let mut one = [0];
        stdin.read_exact(&mut one).unwrap();
        input.push(one[0]);
        if input.ends_with(b"\x1b[201~\n") || input.ends_with(b"\x1b[201~\r") {
            break;
        }
    }
    let text = String::from_utf8(input).unwrap();
    let text = text
        .strip_prefix("\x1b[200~")
        .unwrap()
        .split_once("\x1b[201~")
        .unwrap()
        .0;
    assert!(text.contains("synthetic-native-input"));
    let cwd = fs::canonicalize(env::current_dir().unwrap()).unwrap();
    let config = PathBuf::from(env::var_os("CLAUDE_CONFIG_DIR").unwrap());
    assert!(config.join(".credentials.json").is_file());
    let project = cwd
        .to_str()
        .unwrap()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    let data = config.join("projects").join(project);
    fs::create_dir_all(&data).unwrap();
    let mut transcript = fs::File::create(data.join(format!("{session}.jsonl"))).unwrap();
    for row in [
        json!({"type":"user","cwd":cwd,"sessionId":session,"message":{"role":"user","content":text}}),
        json!({"type":"assistant","cwd":cwd,"sessionId":"different","message":{"content":[{"type":"text","text":"wrong session"}]}}),
        json!({"type":"assistant","cwd":cwd,"sessionId":session,"message":{"id":"msg_native","type":"message","role":"assistant","content":[{"type":"text","text":"synthetic native reply"}],"model":MODEL,"stop_reason":"end_turn","usage":{"input_tokens":7,"output_tokens":3,"cache_read_input_tokens":4,"cache_creation_input_tokens":2}}}),
        json!({"type":"system","subtype":"turn_duration","cwd":cwd,"sessionId":session}),
    ] {
        writeln!(transcript, "{row}").unwrap();
    }
    let _ = stdin.read(&mut [0]);
}

const PRINT: &str = r#"#!/bin/sh
set -eu
[ "$1" = '-p' ]
[ -f "$CLAUDE_CONFIG_DIR/.credentials.json" ]
[ -z "${ANTHROPIC_API_KEY:-}" ]
[ -z "${ANTHROPIC_BASE_URL:-}" ]
IFS= read -r input
case "$input" in
  *"synthetic-native-input"*) ;;
  *) exit 9 ;;
esac
printf '%s\n' \
  '{"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"five_hour","utilization":0.4,"resetsAt":1900000000}}' \
  '{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_native","type":"message","role":"assistant","content":[],"model":"claude-sonnet-4-6","stop_reason":null,"usage":{"input_tokens":7,"output_tokens":0,"cache_read_input_tokens":4,"cache_creation_input_tokens":2}}}}' \
  '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}' \
  '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"synthetic native reply"}}}' \
  '{"type":"stream_event","event":{"type":"content_block_stop","index":0}}' \
  '{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":3}}}' \
  '{"type":"stream_event","event":{"type":"message_stop"}}' \
  '{"type":"result","subtype":"success","is_error":false}'
"#;

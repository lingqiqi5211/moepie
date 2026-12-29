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

#[path = "bridge_native_drain.rs"]
mod drain;

const MODEL: &str = "claude-sonnet-4-6";
const WAIT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy)]
enum Scenario {
    Print,
    PrintFollowup,
    PrintPressure,
    PrintCut,
    PrintAfterFirstDeadline,
    PrintBoundary(Boundary),
    Interactive,
    InteractiveFollowup,
    InteractiveLimit,
    InteractiveCleanup,
    InteractiveFlood,
    StructuredDeadline { print: bool, text: bool },
    LoginPrompt,
}

impl Scenario {
    fn print(self) -> bool {
        matches!(
            self,
            Self::Print
                | Self::PrintFollowup
                | Self::PrintPressure
                | Self::PrintCut
                | Self::PrintAfterFirstDeadline
                | Self::PrintBoundary(_)
                | Self::StructuredDeadline { print: true, .. }
        )
    }
}

#[tokio::test]
async fn native_print_supplies_the_leased_account_and_records_the_cli_reply() {
    native_requests(Scenario::Print).await;
}

#[tokio::test]
async fn native_print_sends_only_the_new_turn_for_matching_history() {
    native_requests(Scenario::PrintFollowup).await;
}

#[tokio::test]
async fn native_print_does_not_restart_after_translated_text_is_delivered() {
    native_requests(Scenario::PrintCut).await;
}

#[tokio::test]
async fn native_print_finishes_after_the_first_token_deadline() {
    native_requests(Scenario::PrintAfterFirstDeadline).await;
}

#[tokio::test]
async fn native_print_reaps_the_idle_child_before_using_its_slot_and_resumes_afterwards() {
    native_requests(Scenario::PrintPressure).await;
}

#[derive(Clone, Copy)]
enum Boundary {
    History,
    Options,
    Agent,
    Config,
    Credential,
    Directory,
}

#[tokio::test]
async fn native_print_requires_the_same_history_settings_and_agent() {
    for boundary in [Boundary::History, Boundary::Options, Boundary::Agent] {
        native_requests(Scenario::PrintBoundary(boundary)).await;
    }
}

#[tokio::test]
async fn native_print_rechecks_the_lease_and_config_directory_before_resuming() {
    for boundary in [Boundary::Config, Boundary::Credential, Boundary::Directory] {
        native_requests(Scenario::PrintBoundary(boundary)).await;
    }
}

#[tokio::test]
async fn native_interactive_uses_the_pty_and_only_this_turns_transcript() {
    native_requests(Scenario::Interactive).await;
}

#[tokio::test]
async fn native_interactive_forks_only_the_new_user_turn() {
    native_requests(Scenario::InteractiveFollowup).await;
}

#[tokio::test]
async fn native_interactive_stores_its_limit_sample_before_returning_the_error() {
    native_requests(Scenario::InteractiveLimit).await;
}

#[tokio::test]
async fn native_interactive_gives_the_terminal_child_time_to_remove_its_lock() {
    native_requests(Scenario::InteractiveCleanup).await;
}

#[tokio::test]
async fn native_interactive_drains_shutdown_output_and_reaps_the_group_at_its_deadline() {
    native_requests(Scenario::InteractiveFlood).await;
}

#[tokio::test]
async fn native_interactive_releases_verified_text_before_the_terminal_result() {
    for text in [true, false] {
        native_requests(Scenario::StructuredDeadline { print: false, text }).await;
    }
}

#[tokio::test]
async fn native_print_with_tools_releases_verified_text_before_the_cli_result() {
    for text in [true, false] {
        native_requests(Scenario::StructuredDeadline { print: true, text }).await;
    }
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
            claude_print_mode: scenario.print(),
            claude_runs_most: i64::from(matches!(scenario, Scenario::PrintPressure)),
            ..Default::default()
        },
    )
    .unwrap();
    put(root.join("logins.json"), &json!([row("a")]));
    let structured = matches!(scenario, Scenario::StructuredDeadline { .. });
    let delayed = matches!(scenario, Scenario::PrintAfterFirstDeadline) || structured;
    let mut provider = claude::provider();
    provider.models.push(MODEL.into());
    provider.proxy = Some("direct".into());
    if delayed {
        provider.options.first_token_seconds = if structured { 2 } else { 1 };
    }
    let providers = ProviderFile::open(&root.join("v2/providers.json")).unwrap();
    providers.insert(provider).unwrap();
    let fallback = if delayed {
        Some(super::bridge::keyed_fallback(root, &providers).await)
    } else {
        None
    };
    let program = root.join("synthetic-claude");
    let helper = root.join("synthetic-terminal-helper");
    let flood = if matches!(scenario, Scenario::InteractiveFlood) {
        Some(drain::Flood::bind().await)
    } else {
        None
    };
    match scenario {
        Scenario::Print => script(&program, PRINT),
        Scenario::PrintFollowup | Scenario::PrintPressure | Scenario::PrintBoundary(_) => {
            script(&program, &PRINT.replace("followup=0", "followup=1"));
        }
        Scenario::PrintCut => script(&program, &PRINT.replace("cut=0", "cut=1")),
        Scenario::PrintAfterFirstDeadline => script(&program, &PRINT.replace("delay=0", "delay=2")),
        Scenario::StructuredDeadline { print: true, text } => {
            script(
                &program,
                &BUFFERED_PRINT.replace("emit=0", if text { "emit=1" } else { "emit=0" }),
            );
        }
        _ => terminal_program(root, &program, &helper, scenario, flood.as_ref()),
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
    let cut = matches!(scenario, Scenario::PrintCut);
    let requests: &[(bool, RequestTurn)] = match scenario {
        Scenario::PrintCut
        | Scenario::PrintAfterFirstDeadline
        | Scenario::InteractiveLimit
        | Scenario::InteractiveCleanup
        | Scenario::InteractiveFlood
        | Scenario::StructuredDeadline { .. } => &[(true, RequestTurn::First)],
        Scenario::PrintBoundary(boundary) => &[
            (false, RequestTurn::First),
            (true, RequestTurn::Boundary(boundary)),
        ],
        Scenario::PrintFollowup | Scenario::InteractiveFollowup => &[
            (false, RequestTurn::First),
            (true, RequestTurn::Followup),
            (true, RequestTurn::Branch),
        ],
        Scenario::PrintPressure => &[
            (false, RequestTurn::First),
            (false, RequestTurn::Pressure),
            (true, RequestTurn::Followup),
        ],
        _ => &[(false, RequestTurn::First), (true, RequestTurn::First)],
    };
    for &(stream, turn) in requests {
        if let RequestTurn::Boundary(boundary) = turn {
            change_boundary(boundary, root);
        }
        let (path, mut body) = if cut {
            (
                "responses",
                json!({"model":format!("claude/{MODEL}"), "stream":true,
                       "input":"synthetic-native-input", "max_output_tokens":30}),
            )
        } else {
            (
                "messages",
                json!({"model":format!("claude/{MODEL}"), "stream":stream,
                       "messages":turn.messages(), "max_tokens":if matches!(turn, RequestTurn::Boundary(Boundary::Options)) { 31 } else { 30 }}),
            )
        };
        if delayed {
            body["model"] = "group/budget-fallback".into();
        }
        if matches!(scenario, Scenario::StructuredDeadline { print: true, .. }) {
            body["tools"] = json!([{"name":"lookup","input_schema":{"type":"object"}}]);
        }
        let mut request = client
            .post(format!("http://{address}/v1/{path}"))
            .header("anthropic-version", "2023-06-01")
            .header("x-session-id", turn.session());
        if matches!(turn, RequestTurn::Boundary(Boundary::Agent)) {
            request = request.header("x-claude-code-agent-id", "synthetic-different-agent");
        }
        let request = request.json(&body);
        if let Scenario::StructuredDeadline { text, .. } = scenario {
            check_first_byte(request, root, text).await;
            continue;
        }
        let reply = async {
            let response = request.send().await.unwrap();
            (response.status(), response.text().await.unwrap())
        };
        let (status, body) = match &flood {
            Some(flood) => flood.verify(root, reply).await,
            None => reply.await,
        };
        if matches!(scenario, Scenario::InteractiveLimit) {
            assert_eq!(status, reqwest::StatusCode::BAD_REQUEST, "{body}");
            continue;
        }
        if matches!(scenario, Scenario::LoginPrompt) {
            assert_eq!(status, reqwest::StatusCode::SERVICE_UNAVAILABLE, "{body}");
            assert!(
                body.contains("requires sign-in before opening its prompt"),
                "{body}"
            );
            continue;
        }
        assert!(status.is_success(), "{status}: {body}");
        assert!(body.contains(turn.reply()), "{body}");
        if cut {
            let events: Vec<serde_json::Value> = body
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .map(|data| serde_json::from_str(data).unwrap())
                .collect();
            let delta = events.iter().position(|event| {
                event["type"] == "response.output_text.delta" && event["delta"] == turn.reply()
            });
            let failed = events
                .iter()
                .position(|event| event["type"] == "response.failed");
            assert!(
                matches!((delta, failed), (Some(delta), Some(failed)) if delta < failed),
                "{body}"
            );
            assert!(
                events
                    .iter()
                    .all(|event| event["type"] != "response.completed"),
                "{body}"
            );
        } else if stream {
            assert_eq!(body.matches("event: message_stop").count(), 1, "{body}");
        }
    }
    stop.send(()).unwrap();
    tokio::time::timeout(WAIT, server).await.unwrap().unwrap();
    running.shutdown().await.unwrap();
    if let Some((stop, server)) = fallback {
        stop.send(()).unwrap();
        tokio::time::timeout(WAIT, server).await.unwrap().unwrap();
    }
    assert!(!root.join("print-was-launched").exists());
    if matches!(scenario, Scenario::InteractiveCleanup) {
        assert_eq!(
            fs::read(root.join("synthetic-cleanup")).unwrap(),
            b"cleaned\n"
        );
        assert!(!root.join("synthetic-oauth-refresh.lock").exists());
    }
    let reading = accounts.kept(&AccountKey {
        provider: "claude".into(),
        id: "a".into(),
    });
    if (scenario.print() && !structured) || matches!(scenario, Scenario::InteractiveLimit) {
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
    if cut {
        assert_eq!(
            fs::read(root.join("v2/synthetic-d2-cut-launches")).unwrap(),
            b"1\n"
        );
        assert_eq!(list.items.len(), 1);
        let row = &list.items[0].record;
        assert_eq!(row.provider_account, "me@example.invalid");
        assert_eq!(row.tries, 1);
        assert_eq!(
            (row.input, row.output, row.cache_read, row.cache_write),
            (7, 0, 4, 2)
        );
        ledger.close().unwrap();
        return;
    }
    assert_eq!(list.items.len(), requests.len());
    if let Scenario::StructuredDeadline { text: false, .. } = scenario {
        let record = &list.items[0].record;
        assert_eq!(
            (
                record.input,
                record.output,
                record.cache_read,
                record.cache_write
            ),
            (9, 4, 0, 0)
        );
        ledger.close().unwrap();
        return;
    }
    for row in list.items {
        assert_eq!(row.record.provider_account, "me@example.invalid");
        assert_eq!(
            (
                row.record.input,
                row.record.output,
                row.record.cache_read,
                row.record.cache_write
            ),
            if matches!(scenario, Scenario::LoginPrompt | Scenario::InteractiveLimit) {
                (0, 0, 0, 0)
            } else {
                (7, 3, 4, 2)
            }
        );
    }
    ledger.close().unwrap();
}

async fn check_first_byte(request: reqwest::RequestBuilder, root: &Path, text: bool) {
    let started = tokio::time::Instant::now();
    let mut response = request.send().await.unwrap();
    assert!(response.status().is_success(), "{}", response.status());
    let mut body = Vec::new();
    let wanted = if text {
        "synthetic native reply"
    } else {
        "answered by keyed relay"
    };
    while let Some(chunk) = response.chunk().await.unwrap() {
        body.extend_from_slice(&chunk);
        if String::from_utf8_lossy(&body).contains(wanted) {
            break;
        }
    }
    assert!(
        String::from_utf8_lossy(&body).contains(wanted),
        "{:?}",
        String::from_utf8_lossy(&body)
    );
    assert!(
        root.join("synthetic-first-byte-started").is_file(),
        "expected the local child to receive the prompt (text={text}, elapsed={:?}): {}",
        started.elapsed(),
        String::from_utf8_lossy(&body)
    );
    if text {
        assert!(!String::from_utf8_lossy(&body).contains("event: message_stop"));
        tokio::time::sleep_until(started + Duration::from_millis(2200)).await;
        fs::write(root.join("synthetic-first-byte-finish"), b"finish").unwrap();
    } else {
        assert!(started.elapsed() >= Duration::from_secs(2));
    }
    while let Some(chunk) = response.chunk().await.unwrap() {
        body.extend_from_slice(&chunk);
    }
    let body = String::from_utf8(body).unwrap();
    assert!(!body.contains("unverified synthetic text"), "{body}");
    if text {
        assert_eq!(body.matches("event: message_stop").count(), 1, "{body}");
        assert_eq!(body.matches(wanted).count(), 1, "{body}");
    } else {
        assert!(!body.contains("synthetic native reply"), "{body}");
    }
}

#[derive(Clone, Copy)]
enum RequestTurn {
    First,
    Pressure,
    Followup,
    Branch,
    Boundary(Boundary),
}

fn change_boundary(boundary: Boundary, root: &Path) {
    let config = claude::account_dir(root, "me@example.invalid");
    match boundary {
        Boundary::Config => put(config.join("settings.json"), &json!({"synthetic":true})),
        Boundary::Credential => {
            let mut auth = row("a")["auth"].clone();
            auth["claudeAiOauth"]["accessToken"] = "synthetic-rotated-access".into();
            auth["claudeAiOauth"]["expiresAt"] = 300.into();
            put(config.join(".credentials.json"), &auth);
        }
        Boundary::Directory => {
            let moved = root.join("synthetic-former-config");
            fs::rename(&config, &moved).unwrap();
            fs::create_dir(&config).unwrap();
            for name in [".credentials.json", ".claude.json"] {
                fs::copy(moved.join(name), config.join(name)).unwrap();
            }
            fs::rename(moved.join("projects"), config.join("projects")).unwrap();
        }
        _ => (),
    }
}

impl RequestTurn {
    fn messages(self) -> serde_json::Value {
        match self {
            Self::First => json!([{"role":"user", "content":"synthetic-native-input"}]),
            Self::Pressure => json!([{"role":"user", "content":"synthetic pressure input"}]),
            Self::Boundary(boundary) => json!([
                {"role":"user", "content":"synthetic-native-input"},
                {"role":"assistant", "content":if matches!(boundary, Boundary::History) { "different reply" } else { "synthetic native reply" }},
                {"role":"user", "content":"synthetic boundary input"},
            ]),
            Self::Followup | Self::Branch => json!([
                {"role":"user", "content":"synthetic-native-input"},
                {"role":"assistant", "content":"synthetic native reply"},
                {"role":"user", "content":if matches!(self, Self::Branch) { "synthetic branch input" } else { "synthetic native follow-up" }},
            ]),
        }
    }

    fn session(self) -> &'static str {
        match self {
            Self::Pressure => "synthetic-d2-pressure",
            _ => "synthetic-d2-conversation",
        }
    }

    fn reply(self) -> &'static str {
        match self {
            Self::First => "synthetic native reply",
            Self::Pressure => "synthetic pressure reply",
            Self::Followup => "continued native reply",
            Self::Branch => "branched native reply",
            Self::Boundary(_) => "fresh native reply",
        }
    }
}

fn script(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn terminal_program(
    root: &Path,
    program: &Path,
    helper: &Path,
    scenario: Scenario,
    flood: Option<&drain::Flood>,
) {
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
    --resume) shift; export SYNTHETIC_D2_HELPER_RESUME="$1";;
    --resume-session-at) shift; export SYNTHETIC_D2_HELPER_CUT="$1";;
  esac
  shift
done
exec {exe} --exact bridge_native::pty_helper --nocapture
"#
        ),
    );
    let marker = literal(&root.join("print-was-launched"));
    let limit = u8::from(matches!(scenario, Scenario::InteractiveLimit));
    let deadline = match scenario {
        Scenario::StructuredDeadline { text, .. } => {
            format!(
                "export SYNTHETIC_D2_DEADLINE={}\nexport SYNTHETIC_D2_DEADLINE_ROOT={}\n",
                u8::from(text),
                literal(root)
            )
        }
        _ => String::new(),
    };
    let cleanup = if matches!(
        scenario,
        Scenario::InteractiveCleanup | Scenario::InteractiveFlood
    ) {
        format!("export SYNTHETIC_D2_CLEANUP={}\n", literal(root))
    } else {
        String::new()
    };
    let flood = flood.map_or_else(String::new, |flood| {
        format!("export SYNTHETIC_D2_FLOOD={}\n", flood.address())
    });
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
    --resume) shift; export SYNTHETIC_D2_RESUME="$1";;
    --fork-session) export SYNTHETIC_D2_FORK=1;;
    --resume-session-at) shift; export SYNTHETIC_D2_CUT="$1";;
  esac
  shift
done
export SYNTHETIC_D2_BLOCKED={blocked}
export SYNTHETIC_D2_LIMIT={limit}
{deadline}{cleanup}{flood}exec {exe} --exact bridge_native::fake_interactive --nocapture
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
    let mut args = vec![
        "--terminal-child".into(),
        program,
        "--session-id".into(),
        session,
    ];
    if let Some(resume) = env::var_os("SYNTHETIC_D2_HELPER_RESUME") {
        args.extend([
            "--resume".into(),
            resume,
            "--fork-session".into(),
            "--resume-session-at".into(),
            env::var_os("SYNTHETIC_D2_HELPER_CUT").unwrap(),
        ]);
    }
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
    let cleanup = env::var_os("SYNTHETIC_D2_CLEANUP").map(|root| {
        let root = PathBuf::from(root);
        let lock = root.join("synthetic-oauth-refresh.lock");
        if !drain::Writer::enabled() {
            fs::write(&lock, b"synthetic").unwrap();
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .unwrap();
        let signal = {
            let _entered = runtime.enter();
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap()
        };
        (root, lock, runtime, signal)
    });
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
    let resumed = env::var("SYNTHETIC_D2_RESUME").ok();
    let reply = if resumed.is_some() {
        assert!(
            !text.contains("synthetic-native-input") && !text.contains("synthetic native reply")
        );
        assert_eq!(env::var("SYNTHETIC_D2_FORK").unwrap(), "1");
        assert_eq!(env::var("SYNTHETIC_D2_CUT").unwrap(), CUT);
        if text.ends_with("synthetic branch input") {
            "branched native reply"
        } else {
            assert!(text.ends_with("synthetic native follow-up"));
            "continued native reply"
        }
    } else {
        assert!(text.contains("synthetic-native-input"));
        "synthetic native reply"
    };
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
    let mut transcript = fs::File::create_new(data.join(format!("{session}.jsonl"))).unwrap();
    if let Some(prior) = resumed {
        assert_ne!(prior, session);
        let mut prior = fs::File::open(data.join(format!("{prior}.jsonl"))).unwrap();
        io::copy(&mut prior, &mut transcript).unwrap();
    }
    if env::var("SYNTHETIC_D2_LIMIT").unwrap() == "1" {
        let user = json!({"type":"user","cwd":cwd,"sessionId":session,"message":{"role":"user","content":text}});
        let failure = json!({"type":"assistant","cwd":cwd,"sessionId":session,"isApiErrorMessage":true,"apiErrorStatus":400,
            "apiErrorParams":{"rate_limit_info":{"rateLimitType":"five_hour","utilization":0.4,"resetsAt":1900000000}},
            "message":{"model":"<synthetic>","content":[{"type":"text","text":"synthetic rate limit"}]}});
        writeln!(transcript, "{user}\n{failure}").unwrap();
        let _ = stdin.read(&mut [0]);
        return;
    }
    let user = json!({"type":"user","cwd":cwd,"sessionId":session,"message":{"role":"user","content":text}});
    let assistant = json!({"type":"assistant","cwd":cwd,"sessionId":session,"uuid":CUT,"message":{"id":"msg_native","type":"message","role":"assistant","content":[{"type":"text","text":reply}],"model":MODEL,"stop_reason":"end_turn","usage":{"input_tokens":7,"output_tokens":3,"cache_read_input_tokens":4,"cache_creation_input_tokens":2}}});
    let done = json!({"type":"system","subtype":"turn_duration","cwd":cwd,"sessionId":session});
    let mut wrong = assistant.clone();
    wrong["sessionId"] = "different".into();
    wrong["message"]["content"][0]["text"] = "unverified synthetic text".into();
    writeln!(transcript, "{user}\n{wrong}").unwrap();
    if let Ok(emit) = env::var("SYNTHETIC_D2_DEADLINE") {
        let root = PathBuf::from(env::var_os("SYNTHETIC_D2_DEADLINE_ROOT").unwrap());
        assert_eq!(
            fs::canonicalize(root.join("v2")).unwrap(),
            cwd.parent().unwrap()
        );
        fs::write(root.join("synthetic-first-byte-started"), b"started").unwrap();
        std::thread::sleep(Duration::from_millis(250));
        if emit == "1" {
            writeln!(transcript, "{assistant}").unwrap();
        }
        for _ in 0..200 {
            if root.join("synthetic-first-byte-finish").is_file() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(root.join("synthetic-first-byte-finish").is_file());
    } else {
        writeln!(transcript, "{assistant}").unwrap();
    }
    let writer = drain::Writer::before_shutdown(&config);
    writeln!(transcript, "{done}").unwrap();
    if let Some((root, lock, runtime, mut signal)) = cleanup {
        assert_eq!(runtime.block_on(signal.recv()), Some(()));
        if let Some(writer) = writer {
            writer.write_through_shutdown();
        }
        // The caller has the reply and closed its pipes. A real CLI can still
        // repaint or log during shutdown, before releasing its account lock.
        io::stderr().write_all(&vec![b'.'; 256 * 1024]).unwrap();
        fs::remove_file(lock).unwrap();
        fs::write(root.join("synthetic-cleanup"), b"cleaned\n").unwrap();
        return;
    }
    let _ = stdin.read(&mut [0]);
}

const CUT: &str = "22222222-2222-4222-8222-222222222222";

const BUFFERED_PRINT: &str = r#"#!/bin/sh
set -eu
[ "$1" = '-p' ]
[ -f "$CLAUDE_CONFIG_DIR/.credentials.json" ]
[ -z "${ANTHROPIC_API_KEY:-}" ]
case "$*" in *--allowedTools*) ;; *) exit 9;; esac
IFS= read -r request
case "$request" in *'synthetic-native-input'*) ;; *) exit 9;; esac
emit=0
: > ../../synthetic-first-byte-started
printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"unverified synthetic text"}}}'
/bin/sleep 0.25
if [ "$emit" = 1 ]; then
  printf '%s\n' '{"type":"assistant","message":{"id":"msg_native","type":"message","role":"assistant","content":[{"type":"text","text":"synthetic native reply"}],"model":"claude-sonnet-4-6","stop_reason":"end_turn","usage":{"input_tokens":7,"output_tokens":3,"cache_read_input_tokens":4,"cache_creation_input_tokens":2}}}'
fi
attempt=0
while [ ! -f ../../synthetic-first-byte-finish ]; do
  [ "$attempt" -lt 200 ] || exit 9
  attempt=$((attempt + 1))
  /bin/sleep 0.05
done
printf '%s\n' '{"type":"result","subtype":"success"}'
"#;

const PRINT: &str = r#"#!/bin/sh
set -eu
[ "$1" = '-p' ]
[ -f "$CLAUDE_CONFIG_DIR/.credentials.json" ]
[ -z "${ANTHROPIC_API_KEY:-}" ]
[ -z "${ANTHROPIC_BASE_URL:-}" ]
followup=0
cut=0
delay=0
if [ "$cut" = 1 ]; then printf '1\n' >> ../synthetic-d2-cut-launches; fi
session=
resume=
fork=0
anchor=
cut_id=22222222-2222-4222-8222-222222222222
cwd=$(pwd -P)
project=$(printf '%s' "$cwd" | /usr/bin/tr -c 'a-zA-Z0-9' '-')
path="$CLAUDE_CONFIG_DIR/projects/$project"
state="$CLAUDE_CONFIG_DIR/synthetic-d2-session"
while [ "$#" -gt 0 ]; do
  case "$1" in
    --session-id) shift; session="$1";;
    --resume) shift; resume="$1";;
    --fork-session) fork=1;;
    --resume-session-at) shift; anchor="$1";;
  esac
  shift
done
if [ -n "$resume" ]; then
  [ "$resume" != "$session" ] && [ "$fork" = 1 ] && [ "$anchor" = "$cut_id" ] || exit 10
  [ -f "$path/$resume.jsonl" ] || exit 10
fi
while IFS= read -r input; do
  reply='synthetic native reply'
  case "$input" in
    *'synthetic native follow-up'*)
      [ "$followup" = 1 ] && [ -n "$resume" ] || exit 11
      case "$input" in *'synthetic-native-input'*|*'synthetic native reply'*) exit 12;; esac
      reply='continued native reply';;
    *'synthetic branch input'*)
      [ "$followup" = 1 ] && [ -n "$resume" ] || exit 11
      case "$input" in *'synthetic-native-input'*|*'continued native reply'*) exit 12;; esac
      reply='branched native reply';;
    *'synthetic pressure input'*)
      [ -z "$resume" ] || exit 13
      prior_pid=$(/bin/cat "$state.pid")
      if kill -0 "$prior_pid" 2>/dev/null; then exit 14; fi
      reply='synthetic pressure reply';;
    *'synthetic boundary input'*)
      [ -z "$resume" ] || exit 16
      case "$input" in *'synthetic-native-input'*) :;; *) exit 16;; esac
      reply='fresh native reply';;
    *'synthetic-native-input'*)
      [ -z "$resume" ] || exit 13
      if [ "$followup" = 1 ]; then
        printf '%s' "$session" > "$state"
        printf '%s' "$$" > "$state.pid"
      fi;;
    *) exit 9;;
  esac
  printf '%s\n' \
  '{"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"five_hour","utilization":0.4,"resetsAt":1900000000}}' \
  '{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_native","type":"message","role":"assistant","content":[],"model":"claude-sonnet-4-6","stop_reason":null,"usage":{"input_tokens":7,"output_tokens":0,"cache_read_input_tokens":4,"cache_creation_input_tokens":2}}}}' \
  '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}' \
  '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"'"$reply"'"}}}' \
  '{"type":"stream_event","event":{"type":"content_block_stop","index":0}}'
  if [ "$cut" = 1 ]; then exit 0; fi
  if [ "$delay" != 0 ]; then /bin/sleep "$delay"; fi
  if [ "$followup" = 1 ]; then
    /bin/mkdir -p "$path"
    [ -n "$session" ] && [ ! -e "$path/$session.jsonl" ] || exit 15
    if [ -n "$resume" ]; then /bin/cat "$path/$resume.jsonl" > "$path/$session.jsonl"; fi
    content=${input#*'"content":'}
    content=${content%%',"role":'*}
    printf '%s\n' \
      '{"type":"user","cwd":"'"$cwd"'","sessionId":"'"$session"'","message":{"role":"user","content":'"$content"'}}' \
      '{"type":"assistant","cwd":"'"$cwd"'","sessionId":"'"$session"'","uuid":"'"$cut_id"'","message":{"id":"msg_native","role":"assistant","content":[{"type":"text","text":"'"$reply"'"}],"model":"claude-sonnet-4-6","stop_reason":"end_turn","usage":{"input_tokens":7,"output_tokens":3,"cache_read_input_tokens":4,"cache_creation_input_tokens":2}}}' \
      >> "$path/$session.jsonl"
  fi
  printf '%s\n' \
  '{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":3}}}' \
  '{"type":"stream_event","event":{"type":"message_stop"}}' \
  '{"type":"result","subtype":"success","is_error":false,"session_id":"'"$session"'"}'
  if [ "$followup" = 0 ]; then exit 0; fi
done
"#;

#![cfg(windows)]

use super::*;
use crate::{
    claude_bridge::{Proxy, wsl::Guest},
    session::SessionKey,
};
use futures_util::future::BoxFuture;
use moepie_core::{
    accounts::{
        AccountKey, Library,
        claude::{Location, View, account_dir},
    },
    clock::SystemClock,
    logins,
    proc::wsl_wire::{FENCE_FILE, LOCK_DIR},
};
use moepie_protocol::{
    Protocol,
    reply::{ReplyMeta, Translation},
    request,
};
use serde_json::json;
use std::{fs, net::Ipv4Addr, path::PathBuf};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::{Instant, sleep, timeout},
};

const WAIT: Duration = Duration::from_secs(20);
const MODEL: &str = "claude-sonnet-4-6";
const USER: &str = "me@example.invalid";

struct Fixture {
    root: PathBuf,
    _base: fs::File,
    snapshots: Option<std::sync::mpsc::Sender<String>>,
    host: Arc<NativeHost>,
    proxy: Arc<LocalProxy>,
}

impl Fixture {
    fn start() -> Self {
        let base = std::env::var_os("MOEPIE_TEST_WSL_ROOT")
            .map(PathBuf::from)
            .expect("set MOEPIE_TEST_WSL_ROOT to an existing isolated Windows test directory");
        assert!(base.is_absolute(), "MOEPIE_TEST_WSL_ROOT must be absolute");
        let pin = moepie_core::fs_store::pin_directory_for_read(&base)
            .expect("MOEPIE_TEST_WSL_ROOT must be an existing directory without a reparse point");
        assert!(
            pin.metadata().unwrap().is_dir(),
            "MOEPIE_TEST_WSL_ROOT must be a directory"
        );
        let base = base.canonicalize().unwrap();
        let root = base.join(format!("wsl-bridge-{}", logins::nonce().unwrap()));
        fs::create_dir(&root).unwrap();
        for name in ["home", "v2"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        fs::write(
            root.join("logins.json"),
            json!([{
                "id":"wsl-fixture","user":USER,"agent":"claude","on":true,"plan":"pro",
                "auth":{"claudeAiOauth":{"accessToken":"test-a","refreshToken":"synthetic-a",
                        "expiresAt":100,"subscriptionType":"pro"}},
                "profile":{"accountUuid":"wsl-fixture","organizationUuid":"fixture-org",
                           "emailAddress":USER,"organizationName":"Synthetic"}
            }])
            .to_string(),
        )
        .unwrap();
        let clock = Arc::new(SystemClock);
        let library =
            Arc::new(Library::new(&root, clock.clone(), vec![Arc::new(View::default())]).unwrap());
        let home = Location::home(&root, Some(&root.join("home")), None).unwrap();
        let accounts = Claude::new(library, home, clock).unwrap();
        let cli = Cli {
            root: root.clone(),
            executable: root.join("no-native-claude.exe"),
            opener: root.join("no-windows-helper.exe"),
            security: None,
            loopback: true,
        };
        let host = NativeHost::new(accounts, cli, None);
        Self {
            root,
            _base: pin,
            snapshots: None,
            host: Arc::new(host),
            proxy: Arc::new(LocalProxy(None)),
        }
    }

    fn call(&self, mode: Mode, messages: Value, tools: bool, ids: Vec<String>) -> Invocation {
        let mut body = json!({"model":MODEL,"max_tokens":40,"stream":true,"messages":messages});
        if tools {
            body["tools"] = json!([{"name":"lookup","input_schema":{"type":"object"}}]);
        }
        Invocation {
            mode,
            account: AccountKey {
                provider: "claude".into(),
                id: "wsl-fixture".into(),
            },
            user: USER.into(),
            model: MODEL.into(),
            session: SessionKey {
                scope: [1; 32],
                conversation: [2; 32],
                lead: None,
                lead_scope: None,
            },
            generation: 1,
            runs_most: 1,
            proxy: self.proxy.clone(),
            request: request::parse(Protocol::Messages, body.to_string().as_bytes()).unwrap(),
            tool_result_ids: ids,
            stream: true,
            deadline: Instant::now() + WAIT,
        }
    }

    fn destination(&self) -> SelectDestination {
        let root = self.root.clone();
        let snapshots = self.snapshots.clone();
        Box::pin(async move {
            let opener = snapshots.as_ref().map(|_| root.join("moepie.exe"));
            let guest = Guest::fixture(&root, opener).await.map_err(|_| {
                Fault::Start(StartError::InteractiveUnavailable(
                    "could not connect to the private Ubuntu-26.04 test helper",
                ))
            })?;
            Ok(guest.map_or(Destination::Native, |guest| {
                if let Some(report) = snapshots {
                    report.send(guest.nonce().to_owned()).unwrap();
                }
                Destination::Guest(Box::new(guest))
            }))
        })
    }

    async fn send(&self, call: Invocation) -> Result<reqwest::Response, StartError> {
        timeout(WAIT, self.host.start_selected(call, self.destination()))
            .await
            .expect("WSL test response headers")
    }

    fn directory(&self) -> PathBuf {
        account_dir(&self.root, USER)
    }

    async fn shutdown(&self) {
        timeout(WAIT, self.host.shutdown()).await.unwrap();
        assert!(!self.directory().join(LOCK_DIR).join(FENCE_FILE).exists());
        assert_eq!(fs::read_dir(self.root.join("v2")).unwrap().count(), 0);
    }

    async fn finish(self) {
        self.shutdown().await;
        assert_eq!(fs::read_dir(self.root.join("home")).unwrap().count(), 0);
        fs::remove_dir_all(self.root).unwrap();
    }
}

struct LocalProxy(Option<u16>);

impl Proxy for LocalProxy {
    fn resolve<'a>(
        &'a self,
        _run: &'a Run,
    ) -> BoxFuture<'a, Result<Box<dyn ChildProxy>, logins::Error>> {
        Box::pin(async move { Ok(Box::new(Self(self.0)) as Box<dyn ChildProxy>) })
    }
}

impl ChildProxy for LocalProxy {
    fn apply(&self, command: Command) -> Command {
        if let Some(port) = self.0 {
            command.env("HTTP_PROXY", format!("http://127.0.0.1:{port}"))
        } else {
            command
        }
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
}

fn user(text: &str) -> Value {
    json!({"role":"user","content":text})
}

async fn message(response: reqwest::Response) -> Value {
    assert!(response.status().is_success());
    let bytes = timeout(WAIT, response.bytes()).await.unwrap().unwrap();
    let mut decoder = Translation::new(
        Protocol::Messages,
        Protocol::Messages,
        ReplyMeta::new(MODEL, "synthetic-wsl-reply", 0),
        false,
    );
    let mut body = decoder.push(&bytes).unwrap();
    decoder.read(None, &mut body).unwrap();
    assert!(decoder.complete());
    serde_json::from_slice(&body).unwrap()
}

async fn wait_for(mut check: impl FnMut() -> bool) {
    timeout(WAIT, async {
        while !check() {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("WSL test witness deadline");
}

#[tokio::test]
#[ignore = "requires the opt-in private Ubuntu-26.04 fixtures"]
async fn windows_wsl_print_and_interactive_resume() {
    verify_resume(Fixture::start()).await;
}

#[tokio::test]
#[ignore = "requires the opt-in private Ubuntu-26.04 fixtures"]
async fn windows_wsl_inline_image_uses_the_linux_workspace_path() {
    let fixture = Fixture::start();
    let request = json!([{"role":"user", "content":[
        {"type":"text","text":"fixture inline"},
        {"type":"image","source":{"type":"base64","media_type":"image/png","data":"cmVk"}},
        {"type":"text","text":"fixture after"}
    ]}]);
    let call = fixture.call(Mode::Interactive, request, false, vec![]);
    let answer = message(fixture.send(call).await.unwrap()).await;
    assert_eq!(
        answer["content"][0]["text"],
        "synthetic wsl image bytes checked"
    );
    let workspaces = fs::read_dir(fixture.root.join("v2")).unwrap();
    for workspace in workspaces {
        let entries = fs::read_dir(workspace.unwrap().path()).unwrap();
        assert!(!entries.into_iter().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("images-")
        }));
    }
    fixture.finish().await;
}

fn companion_fixture() -> (Fixture, std::sync::mpsc::Receiver<String>) {
    let mut fixture = Fixture::start();
    fs::write(fixture.root.join("moepie.exe"), b"synthetic Windows opener").unwrap();
    let base = fixture.root.parent().unwrap();
    for name in ["moepie-cli-linux-amd64", "moepie-cli-linux-arm64"] {
        let source = base.join(name);
        if source.try_exists().unwrap() {
            let _pin = moepie_core::fs_store::pin_immutable_file(&source).unwrap();
            fs::hard_link(source, fixture.root.join(name)).unwrap();
        }
    }
    let (report, snapshots) = std::sync::mpsc::channel();
    fixture.snapshots = Some(report);
    (fixture, snapshots)
}

async fn check_snapshots(snapshots: std::sync::mpsc::Receiver<String>, count: usize) {
    let requests = snapshots
        .try_iter()
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(requests.len(), count, "one distinct helper per launch");
    Guest::assert_snapshots_removed(requests).await;
}

#[tokio::test]
#[ignore = "requires the private Ubuntu-26.04 fixture and its identical Windows-side Linux binary"]
async fn windows_wsl_companion_resumes_across_distinct_private_snapshots() {
    let (fixture, snapshots) = companion_fixture();
    verify_resume(fixture).await;
    check_snapshots(snapshots, 4).await;
}

#[tokio::test]
#[ignore = "requires the private Ubuntu-26.04 fixture and its identical Windows-side Linux binary"]
async fn windows_wsl_companion_tool_children_use_the_same_private_snapshot() {
    let (fixture, snapshots) = companion_fixture();
    let interactive = tool_roundtrip(&fixture, Mode::Interactive).await;
    let print = tool_roundtrip(&fixture, Mode::Print).await;
    assert_eq!(interactive, print);
    if print {
        assert_eq!(
            fs::read(fixture.directory().join("fixture-print-cleaned")).unwrap(),
            b"complete"
        );
        println!("both MCP children used the per-run companion and returned a tool result");
        corrected_print(&fixture).await;
    } else {
        println!("loopback unreachable, both MCP launches refused before sending the tool key");
    }
    fixture.finish().await;
    check_snapshots(snapshots, if print { 3 } else { 2 }).await;
}

async fn corrected_print(fixture: &Fixture) {
    let original = user("fixture written call");
    let first = fixture.call(Mode::Print, json!([original]), true, vec![]);
    let reply = message(fixture.send(first).await.unwrap()).await;
    assert_eq!(reply["stop_reason"], "tool_use");
    assert_eq!(reply["content"].as_array().unwrap().len(), 1);
    assert_eq!(reply["usage"]["input_tokens"], 14);
    assert_eq!(reply["usage"]["output_tokens"], 6);
    assert!(!reply.to_string().contains("fabricated"));
    finish_tool(fixture, Mode::Print, original, reply).await;
    assert_eq!(
        fs::read(fixture.directory().join("fixture-correction")).unwrap(),
        b"one line then EOF"
    );
    println!("WSL Print corrected one written call and resumed the real tool");
}

async fn verify_resume(fixture: Fixture) {
    for (mode, label) in [(Mode::Print, "print"), (Mode::Interactive, "interactive")] {
        let first = user("fixture first");
        let response = fixture
            .send(fixture.call(mode, json!([first]), false, vec![]))
            .await
            .unwrap();
        let answer = message(response).await;
        assert_eq!(
            answer["content"][0]["text"],
            format!("synthetic wsl {label} reply")
        );
        assert_eq!(answer["usage"]["input_tokens"], 7);
        let history = json!([first, {"role":"assistant","content":answer["content"]}, user("fixture follow")]);
        let response = fixture
            .send(fixture.call(mode, history, false, vec![]))
            .await
            .unwrap();
        let answer = message(response).await;
        assert_eq!(
            answer["content"][0]["text"],
            format!("synthetic wsl {label} reply")
        );
        println!("{label} response and guest-bound transcript resume passed");
    }
    // Only the native attempt below may touch the home gate. Guest runs
    // must leave even the lock directory absent.
    let home = fixture.root.join("home");
    assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
    fs::write(
        fixture.root.join("settings.json"),
        b"{\"noWSLAgents\":true}",
    )
    .unwrap();
    assert!(matches!(
        fixture
            .send(fixture.call(
                Mode::Print,
                json!([user("fixture disabled")]),
                false,
                vec![]
            ))
            .await,
        Err(StartError::Unavailable)
    ));
    fixture.shutdown().await;
    // Native admission takes the home gate before resolving the missing CLI.
    let locks = home.join(LOCK_DIR);
    assert_eq!(fs::read_dir(home).unwrap().count(), 1);
    assert!(fs::symlink_metadata(&locks).unwrap().is_dir());
    assert_eq!(fs::read_dir(&locks).unwrap().count(), 1);
    let gate = locks.join("admit.lock");
    assert!(fs::symlink_metadata(&gate).unwrap().is_file());
    fs::File::open(gate).unwrap().try_lock().unwrap();
    fs::remove_dir_all(fixture.root).unwrap();
}

#[tokio::test]
#[ignore = "requires the opt-in private Ubuntu-26.04 fixtures"]
async fn windows_wsl_print_keeps_ownership_until_slow_exit_and_rejects_nonzero_status() {
    let fixture = Fixture::start();
    let successful = fixture.call(
        Mode::Print,
        json!([user("fixture slow exit")]),
        false,
        vec![],
    );
    let answer = message(fixture.send(successful).await.unwrap()).await;
    assert_eq!(answer["content"][0]["text"], "synthetic wsl print reply");
    assert_eq!(
        fs::read(fixture.directory().join("fixture-print-cleaned")).unwrap(),
        b"complete"
    );
    let failed = fixture.call(
        Mode::Print,
        json!([user("fixture nonzero exit")]),
        false,
        vec![],
    );
    assert!(matches!(
        fixture.send(failed).await,
        Err(StartError::Transport)
    ));
    fixture.finish().await;
}

#[tokio::test]
#[ignore = "requires the private Ubuntu-26.04 fixture and its identical Windows-side Linux binary"]
async fn windows_wsl_print_disconnect_and_exit_timeout_reap_before_readmission() {
    let (fixture, snapshots) = companion_fixture();
    let directory = fixture.directory();
    let fence = directory.join(LOCK_DIR).join(FENCE_FILE);
    for marker in ["print-drop", "print-timeout"] {
        let input = user(&format!("fixture {marker}"));
        let call = fixture.call(Mode::Print, json!([input]), false, vec![]);
        let mut pending = Box::pin(fixture.host.start_selected(call, fixture.destination()));
        // The fixture has flushed a successful Result and forked a detached child.
        // Neither is evidence that the CLI exited or its lease can be reused.
        tokio::select! {
            biased;
            reply = &mut pending => panic!("premature Print completion: {reply:?}"),
            () = wait_for(|| directory.join(format!("fixture-{marker}")).is_file()) => {}
        }
        assert!(fence.is_file());
        let term = directory.join(format!("fixture-{marker}-term"));
        assert!(!term.exists());
        if marker == "print-drop" {
            drop(pending);
            timeout(Duration::from_secs(8), wait_for(|| term.is_file()))
                .await
                .expect("disconnect must not wait for the 10-second exit deadline");
            assert!(fence.is_file(), "the detached child still ignores TERM");
            wait_for(|| !fence.exists()).await;
        } else {
            assert!(matches!(
                timeout(WAIT, pending)
                    .await
                    .expect("bounded Print teardown"),
                Err(StartError::Transport)
            ));
            let elapsed_ns = fs::read_to_string(term).unwrap().parse::<u64>().unwrap();
            assert!(Duration::from_nanos(elapsed_ns) >= Duration::from_secs(10));
            assert!(!fence.exists());
        }
    }
    let input = user("fixture print reaped");
    let recovered = fixture.call(Mode::Print, json!([input]), false, vec![]);
    let answer = message(fixture.send(recovered).await.unwrap()).await;
    assert_eq!(answer["content"][0]["text"], "synthetic wsl print reply");
    fixture.finish().await;
    check_snapshots(snapshots, 3).await;
}

#[tokio::test]
#[ignore = "requires the opt-in private Ubuntu-26.04 fixtures"]
async fn windows_wsl_early_exit_and_cancellation_reap_before_readmission() {
    let fixture = Fixture::start();
    let early = fixture.call(Mode::Print, json!([user("fixture early")]), false, vec![]);
    assert!(matches!(
        fixture.send(early).await,
        Err(StartError::Transport)
    ));
    assert!(fixture.directory().join("fixture-early").is_file());
    let cancel = fixture.call(
        Mode::Interactive,
        json!([user("fixture cancel")]),
        false,
        vec![],
    );
    let host = fixture.host.clone();
    let destination = fixture.destination();
    let pending = tokio::spawn(async move { host.start_selected(cancel, destination).await });
    wait_for(|| fixture.directory().join("fixture-cancel").is_file()).await;
    let fence = fixture.directory().join(LOCK_DIR).join(FENCE_FILE);
    assert!(fence.is_file());
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    wait_for(|| !fence.exists()).await;
    let recovered = fixture.call(Mode::Print, json!([user("fixture reaped")]), false, vec![]);
    let answer = message(fixture.send(recovered).await.unwrap()).await;
    assert_eq!(answer["content"][0]["text"], "synthetic wsl print reply");
    fixture.finish().await;
    println!(
        "launcher early exit and cancelled PTY both reaped detached descendants before re-admission"
    );
}

#[tokio::test]
#[ignore = "requires the opt-in private Ubuntu-26.04 fixtures"]
async fn windows_wsl_tools_and_proxy_follow_the_witnessed_loopback() {
    let mut fixture = Fixture::start();
    let tool_chain = tool_roundtrip(&fixture, Mode::Interactive).await;
    if tool_chain {
        assert!(tool_roundtrip(&fixture, Mode::Print).await);
        assert_eq!(
            fs::read(fixture.directory().join("fixture-print-cleaned")).unwrap(),
            b"complete"
        );
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    assert!(!matches!(port, 3425 | 3430));
    fixture.proxy = Arc::new(LocalProxy(Some(port)));
    let proxy = fixture.call(Mode::Print, json!([user("fixture proxy")]), false, vec![]);
    let trace = tokio::spawn(proxy_witness(listener));
    match fixture.send(proxy).await {
        Ok(response) => {
            assert!(
                tool_chain,
                "tool loopback should match the proxy reachability"
            );
            assert_eq!(
                message(response).await["content"][0]["text"],
                "synthetic wsl print reply"
            );
            timeout(WAIT, trace).await.unwrap().unwrap();
            println!("guest Linux MCP stdio and proxy both reached the private Windows loopback");
        }
        Err(StartError::Proxy) => {
            assert!(!tool_chain);
            assert!(!trace.is_finished());
            trace.abort();
            assert!(trace.await.unwrap_err().is_cancelled());
            println!(
                "tool and proxy launches both rejected before guest start when Windows loopback was unreachable"
            );
        }
        other => panic!("unexpected guest proxy outcome: {other:?}"),
    }
    fixture.finish().await;
}

async fn proxy_witness(listener: TcpListener) {
    let (mut peer, _) = listener.accept().await.unwrap();
    let mut input = [0; 20];
    peer.read_exact(&mut input).await.unwrap();
    assert_eq!(&input, b"synthetic wsl proxy\n");
    peer.write_all(b"fixture proxy passed\n").await.unwrap();
}

async fn tool_roundtrip(fixture: &Fixture, mode: Mode) -> bool {
    let original = user("fixture tool fixture slow exit");
    let first = fixture.call(mode, json!([original]), true, vec![]);
    let reply = match fixture.send(first).await {
        Ok(response) => message(response).await,
        Err(StartError::InteractiveUnavailable(
            "Claude WSL cannot reach the private tool channel",
        )) => return false,
        other => panic!("unexpected guest tool outcome: {other:?}"),
    };
    finish_tool(fixture, mode, original, reply).await;
    true
}

async fn finish_tool(fixture: &Fixture, mode: Mode, original: Value, reply: Value) {
    let tool = &reply["content"][0];
    assert_eq!(tool["type"], "tool_use");
    assert_eq!(tool["name"], "lookup");
    assert_eq!(tool["input"], json!({"item":"synthetic"}));
    let id = tool["id"].as_str().unwrap().to_owned();
    let history = json!([original, {"role":"assistant","content":[tool]},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":"synthetic wsl tool answer"}]}]);
    let result = fixture.call(mode, history, true, vec![id]);
    let answer = message(fixture.send(result).await.unwrap()).await;
    assert_eq!(answer["content"][0]["text"], "synthetic wsl tool answer");
}

use super::accounts::{put, row, setup};
use moepie_core::{
    accounts::claude::{self, Cli, Location},
    clock::SystemClock,
    gateway_settings::{GatewaySettings, Inputs},
    providers::{ProviderFile, ProviderStore},
    usage::{Filter, Ledger, Page, SqliteLedger},
};
use moepie_protocol::{
    Protocol,
    reply::{ReplyMeta, Translation},
};
use moepie_server::{Running, live::Runtime, refresh::Workers};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, IsTerminal, Read, Write},
    net::{Ipv4Addr, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::{io::AsyncWriteExt, sync::oneshot};

const MODEL: &str = "claude-sonnet-4-6";
const WAIT: Duration = Duration::from_secs(20);
const INPUT: &str = "synthetic-lookup";

#[tokio::test]
async fn print_tools_are_scoped_to_their_parked_run_and_ledger() {
    roundtrip(true).await;
}

#[tokio::test]
async fn interactive_tools_are_scoped_to_their_parked_run_and_ledger() {
    roundtrip(false).await;
}

async fn roundtrip(print: bool) {
    let (temp, _) = setup();
    let root = temp.path();
    Inputs::initialize(
        root,
        GatewaySettings {
            claude_print_mode: print,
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
    let cli = programs(root);
    let home = Location::home(root, Some(&root.join("home")), None).unwrap();
    let runtime = Arc::new(
        Runtime::with_local_accounts(root, Arc::new(SystemClock), None, home, cli).unwrap(),
    );
    let blocked = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let metadata = format!("http://{}/disabled", blocked.local_addr().unwrap());
    let running = Running::with_host(runtime, Default::default(), None, move |r| {
        Workers::with_metadata(r, metadata)
    })
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1/messages", listener.local_addr().unwrap());
    let (stop, exit) = oneshot::channel();
    let app = moepie_gateway::routes(running.gateway.clone());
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
    let send = |name: &'static str, messages: Value| {
        let request = client
            .post(&endpoint)
            .header("anthropic-version", "2023-06-01")
            .header("x-session-id", name)
            .json(
                &json!({"model":format!("claude/{MODEL}"), "max_tokens":30, "stream":true,
                "messages":messages,"tools":[{"name":"lookup","input_schema":{"type":"object"}}]}),
            );
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            let body = response.text().await.unwrap();
            let reply = if status.is_success() {
                let mut decoded = Translation::new(
                    Protocol::Messages,
                    Protocol::Messages,
                    ReplyMeta::new(MODEL, "synthetic-tool-reply", 0),
                    false,
                );
                let mut message = decoded.push(body.as_bytes()).unwrap();
                decoded.read(None, &mut message).unwrap();
                assert!(decoded.complete(), "{body}");
                serde_json::from_slice(&message).unwrap_or_else(|error| panic!("{error}: {body}"))
            } else {
                serde_json::from_str(&body).unwrap_or_else(|_| Value::String(body))
            };
            (status.as_u16(), reply)
        }
    };
    let original = json!({"role":"user","content":INPUT});
    let start = json!([original]);
    let (a, b) = tokio::join!(send("A", start.clone()), send("B", start.clone()));
    for (status, body) in [&a, &b] {
        assert_eq!(*status, 200, "{body}");
        assert_eq!(body["stop_reason"], "tool_use", "{body}");
        assert_eq!(body["content"][0]["name"], "lookup", "{body}");
        assert_eq!(body["usage"]["input_tokens"], 7, "{body}");
    }
    assert_ne!(a.1["content"][0]["id"], b.1["content"][0]["id"]);
    let continuation = |reply: &Value, answer: &str| {
        json!([original, {"role":"assistant","content":reply["content"]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":reply["content"][0]["id"],"content":answer}]}])
    };
    let result_a = continuation(&a.1, "from A");
    assert_eq!(send("B", result_a.clone()).await.0, 400);
    let result_b = continuation(&b.1, "from B");
    let (a, b) = tokio::join!(send("A", result_a.clone()), send("B", result_b));
    for ((status, body), answer) in [(a, "from A"), (b, "from B")] {
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["content"][0]["text"], answer, "{body}");
        assert_eq!(body["usage"]["input_tokens"], 11, "{body}");
    }
    assert_eq!(send("A", result_a).await.0, 400);

    let interrupt = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = interrupt.local_addr().unwrap().port();
    assert!(!matches!(port, 3425 | 3430));
    let original = json!({"role":"user", "content":format!("{INPUT} TEST-EXIT:{port}")});
    let (status, early) = send("D", json!([original])).await;
    assert_eq!(status, 200, "{early}");
    assert_eq!(early["stop_reason"], "tool_use");
    let (mut process, _) = tokio::time::timeout(WAIT, interrupt.accept())
        .await
        .unwrap()
        .unwrap();
    process.write_all(b"X").await.unwrap();
    tokio::time::timeout(WAIT, async {
        while workspaces(root) != 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let stale = json!([original, {"role":"assistant","content":early["content"]},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":early["content"][0]["id"],"content":"stale"}]}]);
    assert_eq!(send("D", stale).await.0, 400);

    assert_eq!(send("C", start).await.0, 200);
    assert_eq!(workspaces(root), 1);
    stop.send(()).unwrap();
    tokio::time::timeout(WAIT, server).await.unwrap().unwrap();
    tokio::time::timeout(WAIT, running.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(workspaces(root), 0);
    let ledger = SqliteLedger::open(&root.join("v2")).unwrap();
    let mut accounted = ledger
        .requests(&Filter::default(), &Page::default())
        .unwrap()
        .items
        .into_iter()
        .map(|r| (r.record.input, r.record.output))
        .collect::<Vec<_>>();
    accounted.sort_unstable();
    assert_eq!(
        accounted,
        [
            (0, 0),
            (0, 0),
            (0, 0),
            (7, 3),
            (7, 3),
            (7, 3),
            (7, 3),
            (11, 5),
            (11, 5)
        ]
    );
    ledger.close().unwrap();
}

fn workspaces(root: &Path) -> usize {
    fs::read_dir(root.join("v2"))
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("claude-reply-")
        })
        .count()
}

fn programs(root: &Path) -> Cli {
    let exe = env::current_exe().unwrap();
    let exe = format!("'{}'", exe.to_str().unwrap().replace('\'', "'\\''"));
    let program = root.join("fake-claude");
    let opener = root.join("fake-moepie");
    let scripts = [
        (
            &program,
            format!(
                r#"#!/bin/sh
set -eu
export FAKE_D2_CLI=1
while [ "$#" -gt 0 ]; do
  case "$1" in
    -p) export FAKE_D2_PRINT=1;;
    --session-id) shift; export FAKE_D2_SESSION="$1";;
    --mcp-config) shift; export FAKE_D2_MCP="$1";;
    --allowedTools) shift; export FAKE_D2_ALLOWED="$1";;
    --tools) shift; [ -z "$1" ];;
  esac
  shift
done
if [ "${{FAKE_D2_PRINT:-}}" = 1 ]; then
  {exe} --exact bridge_tools::fake_claude --nocapture | awk '/^\{{/ {{ print; fflush() }}'
else
  exec {exe} --exact bridge_tools::fake_claude --nocapture
fi
"#
            ),
        ),
        (
            &opener,
            format!(
                r#"#!/bin/sh
set -eu
case "$1" in
  --terminal-child) export FAKE_D2_PROGRAM="$2"; shift 2;;
  --claude-tool-child) unset FAKE_D2_PROGRAM; export FAKE_D2_HELPER=1; shift;;
  *) exit 9;;
esac
while [ "$#" -gt 0 ]; do
  case "$1" in
    -p) exit 9;;
    --session-id) shift; export FAKE_D2_SESSION="$1";;
    --mcp-config) shift; export FAKE_D2_MCP="$1";;
    --allowedTools) shift; export FAKE_D2_ALLOWED="$1";;
  esac
  shift
done
exec {exe} --exact bridge_tools::fake_moepie --nocapture
"#
            ),
        ),
    ];
    for (path, text) in scripts {
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    Cli {
        root: root.into(),
        executable: program,
        opener,
        security: None,
        loopback: false,
    }
}

#[test]
fn fake_moepie() {
    if let Some(program) = env::var_os("FAKE_D2_PROGRAM") {
        let session = env::var_os("FAKE_D2_SESSION").unwrap();
        let args = [
            "--terminal-child".into(),
            program,
            "--session-id".into(),
            session,
            "--mcp-config".into(),
            env::var_os("FAKE_D2_MCP").unwrap(),
            "--allowedTools".into(),
            env::var_os("FAKE_D2_ALLOWED").unwrap(),
            "--tools".into(),
            "".into(),
        ];
        std::process::exit(
            moepie_core::proc::terminal_child(&args)
                .unwrap()
                .unwrap()
                .into(),
        );
    }
    if env::var_os("FAKE_D2_HELPER").is_some() {
        let result = moepie_server::claude_tool_child(&["--claude-tool-child".into()]).unwrap();
        std::process::exit(i32::from(result.is_err()));
    }
}

#[test]
fn fake_claude() {
    if env::var_os("FAKE_D2_CLI").is_none() {
        return;
    }
    assert!(env::var_os("ANTHROPIC_API_KEY").is_none());
    let mode = if env::var_os("FAKE_D2_PRINT").is_some() {
        None
    } else {
        Some(env::var("FAKE_D2_SESSION").unwrap())
    };
    let mut tool = Helper::start();
    let listing = tool.request(1, "tools/list", json!({}));
    let alias = listing["result"]["tools"][0]["name"].as_str().unwrap();
    let full_name = format!("mcp__tools__{alias}");
    assert_eq!(env::var("FAKE_D2_ALLOWED").unwrap(), full_name);
    let mut input = io::stdin().lock();
    let mut output: Box<dyn Write> = if let Some(session) = &mode {
        assert!(io::stdout().is_terminal() && io::stdin().is_terminal());
        print!("\x1b[2J\x1b[H────────\r\n❯\r\n────────\r\n");
        io::stdout().flush().unwrap();
        let prompt = paste(&mut input);
        assert!(prompt.contains(INPUT));
        exit_on_signal(&prompt);
        let cwd = fs::canonicalize(env::current_dir().unwrap()).unwrap();
        let config = PathBuf::from(env::var_os("CLAUDE_CONFIG_DIR").unwrap());
        let project: String = cwd
            .to_str()
            .unwrap()
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect();
        let dir = config.join("projects").join(project);
        fs::create_dir_all(&dir).unwrap();
        let mut transcript = fs::File::create(dir.join(format!("{session}.jsonl"))).unwrap();
        writeln!(
            transcript,
            "{}",
            json!({"type":"user","cwd":cwd,"sessionId":session,"message":{"content":prompt}})
        )
        .unwrap();
        Box::new(transcript)
    } else {
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
        assert!(line.contains(INPUT));
        exit_on_signal(&line);
        Box::new(io::stdout())
    };
    let assistant = |id: &str, reason: &str, content: Value, tokens: (u32, u32)| {
        let mut record = json!({"type":"assistant","message":{
            "id":id,"type":"message","role":"assistant","model":MODEL,"content":content,
            "stop_reason":reason,"usage":{"input_tokens":tokens.0,"output_tokens":tokens.1}
        }});
        if let Some(session) = &mode {
            record["sessionId"] = session.clone().into();
        }
        record
    };
    let tool_input = json!({"item":"synthetic"});
    writeln!(
        output,
        "{}",
        assistant(
            "msg_tools",
            "tool_use",
            json!([{"type":"tool_use", "id":"toolu_fake", "name":full_name,"input":tool_input}]),
            (7, 3)
        )
    )
    .unwrap();
    output.flush().unwrap();
    let response = tool.request(
        2,
        "tools/call",
        json!({"name":alias,"arguments":tool_input,"_meta":{"claudecode/toolUseId":"toolu_fake"}}),
    );
    assert_eq!(response["result"]["isError"], false, "{response}");
    let answer = response["result"]["content"][0]["text"].as_str().unwrap();
    writeln!(
        output,
        "{}",
        assistant(
            "msg_final",
            "end_turn",
            json!([{"type":"text","text":answer}]),
            (11, 5)
        )
    )
    .unwrap();
    let done = if let Some(session) = &mode {
        json!({"type":"system","subtype":"turn_duration","sessionId":session})
    } else {
        json!({"type":"result","subtype":"success"})
    };
    writeln!(output, "{done}").unwrap();
    output.flush().unwrap();
    tool.finish();
    if mode.is_none() {
        std::process::exit(0);
    }
    let _ = input.read(&mut [0]);
}

fn exit_on_signal(text: &str) {
    let Some((_, control)) = text.split_once("TEST-EXIT:") else {
        return;
    };
    let digits: String = control.chars().take_while(char::is_ascii_digit).collect();
    let port = digits.parse::<u16>().unwrap();
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    std::thread::spawn(move || {
        let mut signal = [0];
        socket.read_exact(&mut signal).unwrap();
        assert_eq!(signal, [b'X']);
        std::process::exit(37);
    });
}

fn paste(input: &mut impl Read) -> String {
    let mut bytes = Vec::new();
    loop {
        assert!(bytes.len() <= 4096);
        let mut byte = [0];
        input.read_exact(&mut byte).unwrap();
        bytes.push(byte[0]);
        if bytes.ends_with(b"\x1b[201~\n") || bytes.ends_with(b"\x1b[201~\r") {
            break;
        }
    }
    let text = String::from_utf8(bytes).unwrap();
    text.strip_prefix("\x1b[200~")
        .unwrap()
        .split_once("\x1b[201~")
        .unwrap()
        .0
        .to_owned()
}

struct Helper {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Helper {
    fn start() -> Self {
        let config = env::var("FAKE_D2_MCP").unwrap();
        let capability = env::var("MOEPIE_CLAUDE_TOOL_CHANNEL").unwrap();
        assert!(!config.contains(&capability));
        let parsed: Value = serde_json::from_str(&config).unwrap();
        let mcp = &parsed["mcpServers"]["tools"];
        assert_eq!(mcp["args"], json!(["--claude-tool-child"]));
        let mut child = std::process::Command::new(mcp["command"].as_str().unwrap())
            .arg("--claude-tool-child")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            input,
            output,
        }
    }

    fn request(&mut self, id: u32, method: &str, params: Value) -> Value {
        writeln!(
            self.input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
        self.input.flush().unwrap();
        let mut line = String::new();
        loop {
            line.clear();
            assert_ne!(self.output.read_line(&mut line).unwrap(), 0);
            if let Ok(value) = serde_json::from_str::<Value>(&line) {
                assert_eq!(value["id"], id);
                return value;
            }
        }
    }

    fn finish(self) {
        let Self {
            mut child,
            input,
            output: _,
        } = self;
        drop(input);
        assert!(child.wait().unwrap().success());
    }
}

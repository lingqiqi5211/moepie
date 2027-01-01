use super::{put, row, setup};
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
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::{io::AsyncWriteExt, sync::oneshot};

pub(super) const MODEL: &str = "claude-sonnet-4-6";
pub(super) const WAIT: Duration = Duration::from_secs(20);
const INPUT: &str = "synthetic-lookup";

#[path = "bridge_written_child.rs"]
mod written;

pub(super) struct Gateway {
    pub client: reqwest::Client,
    pub endpoint: String,
    pub(super) running: Running,
    stop: oneshot::Sender<()>,
    server: tokio::task::JoinHandle<()>,
    _metadata_listener: tokio::net::TcpListener,
}

impl Gateway {
    pub(super) async fn start(root: &Path, settings: GatewaySettings, cli: Cli) -> Self {
        Self::with_accounts(root, settings, cli, json!([row("a")]), None).await
    }

    pub(super) async fn with_accounts(
        root: &Path,
        settings: GatewaySettings,
        cli: Cli,
        logins: Value,
        caps: Option<Value>,
    ) -> Self {
        Inputs::initialize(root, settings).unwrap();
        put(root.join("logins.json"), &logins);
        let mut provider = claude::provider();
        if let Some(caps) = caps {
            provider.billing.insert(
                "accountCaps".into(),
                serde_json::value::to_raw_value(&caps).unwrap(),
            );
        }
        provider.models.push(MODEL.into());
        provider.proxy = Some("direct".into());
        ProviderFile::open(&root.join("v2/providers.json"))
            .unwrap()
            .insert(provider)
            .unwrap();
        let home = Location::home(root, Some(&root.join("home")), None).unwrap();
        let runtime = Arc::new(
            Runtime::with_local_accounts(root, Arc::new(SystemClock), None, home, cli).unwrap(),
        );
        let metadata_listener = bind().await;
        let metadata = format!(
            "http://{}/disabled",
            metadata_listener.local_addr().unwrap()
        );
        let running = Running::with_host(runtime, Default::default(), None, move |r| {
            Workers::with_metadata(r, metadata)
        })
        .await
        .unwrap();
        let listener = bind().await;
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
        Self {
            client,
            endpoint,
            running,
            stop,
            server,
            _metadata_listener: metadata_listener,
        }
    }

    pub(super) async fn shutdown(self) {
        self.stop.send(()).unwrap();
        tokio::time::timeout(WAIT, self.server)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(WAIT, self.running.shutdown())
            .await
            .unwrap()
            .unwrap();
    }
}

pub(super) async fn bind() -> tokio::net::TcpListener {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    assert!(!matches!(
        listener.local_addr().unwrap().port(),
        3425 | 3430
    ));
    listener
}

pub(super) async fn mcp_before_transcript(programs: impl FnOnce(&Path) -> Cli) {
    let (temp, _) = setup();
    let root = temp.path();
    let gateway = Gateway::start(root, GatewaySettings::default(), programs(root)).await;
    let send = |messages: Value| {
        gateway
            .client
            .post(&gateway.endpoint)
            .header("anthropic-version", "2023-06-01")
            .header("x-session-id", "mcp-first")
            .json(
                &json!({"model":format!("claude/{MODEL}"),"max_tokens":30,"stream":true,
                "messages":messages,"tools":[{"name":"lookup","input_schema":{"type":"object"}}]}),
            )
            .send()
    };
    let user = json!({"role":"user","content":format!("{INPUT} TEST-MCP-FIRST")});
    let response = send(json!([user])).await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert!(status.is_success(), "{status}: {body}");
    let tool = decode_reply(&body);
    assert_eq!(tool["stop_reason"], "tool_use");
    assert_eq!(tool["content"].as_array().unwrap().len(), 1);
    assert_eq!(tool["content"][0]["name"], "lookup");
    assert_eq!(tool["content"][0]["input"], json!({"item":"synthetic"}));
    let response = send(json!([user, {"role":"assistant","content":tool["content"]},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":tool["content"][0]["id"],"content":"mcp first answer"}]}])).await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert!(status.is_success(), "{status}: {body}");
    let reply = decode_reply(&body);
    assert_eq!(
        reply["content"],
        json!([{"type":"text","text":"mcp first answer"}])
    );
    assert_eq!(reply["usage"]["input_tokens"], 18);
    assert_eq!(reply["usage"]["output_tokens"], 8);
    gateway.shutdown().await;
    assert_eq!(workspaces(root), 0);
}

pub(super) async fn roundtrip(print: bool, programs: impl FnOnce(&Path) -> Cli) {
    let (temp, _) = setup();
    let root = temp.path();
    let settings = GatewaySettings {
        claude_print_mode: print,
        ..Default::default()
    };
    let gateway = Gateway::start(root, settings, programs(root)).await;
    let send = |name: &'static str, messages: Value| {
        let request = gateway
            .client
            .post(&gateway.endpoint)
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
                decode_reply(&body)
            } else {
                serde_json::from_str(&body).unwrap_or(Value::String(body))
            };
            (status.as_u16(), reply)
        }
    };
    let user_text = if print {
        INPUT.to_owned()
    } else {
        format!("{INPUT} TEST-PAINT")
    };
    let original = json!({"role":"user","content":user_text});
    let start = json!([original]);
    let (a, b) = tokio::join!(send("A", start.clone()), send("B", start.clone()));
    for (status, body) in [&a, &b] {
        assert_eq!(*status, 200, "{body}");
        assert_eq!(body["stop_reason"], "tool_use", "{body}");
        assert_eq!(body["content"][0]["name"], "lookup", "{body}");
        assert_eq!(body["usage"]["input_tokens"], 7, "{body}");
    }
    assert_ne!(a.1["content"][0]["id"], b.1["content"][0]["id"]);
    if !print {
        painted_while_parked(root).await;
    }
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
    assert_eq!(
        workspaces(root),
        0,
        "completed tool requests must release their workspaces"
    );

    let interrupt = bind().await;
    let port = interrupt.local_addr().unwrap().port();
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
    gateway.shutdown().await;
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

pub(super) fn decode_reply(body: &str) -> Value {
    let mut decoded = Translation::new(
        Protocol::Messages,
        Protocol::Messages,
        ReplyMeta::new(MODEL, "synthetic-bridge-reply", 0),
        false,
    );
    let mut message = decoded.push(body.as_bytes()).unwrap();
    decoded.read(None, &mut message).unwrap();
    assert!(decoded.complete(), "{body}");
    serde_json::from_slice(&message).unwrap_or_else(|error| panic!("{error}: {body}"))
}

pub(super) fn workspaces(root: &Path) -> usize {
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

async fn painted_while_parked(root: &Path) {
    let active: Vec<PathBuf> = fs::read_dir(root.join("v2"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("claude-reply-")
        })
        .collect();
    assert_eq!(active.len(), 2);
    for work in &active {
        fs::write(work.join("synthetic-paint"), b"start").unwrap();
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        while !active
            .iter()
            .all(|work| work.join("synthetic-painted").is_file())
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("PTY output must drain while both tool calls are parked");
}

fn paint() -> std::thread::JoinHandle<()> {
    std::thread::spawn(|| {
        let trigger = Path::new("synthetic-paint");
        while !trigger.is_file() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let row = [b'x'; 4096];
        let mut output = io::stderr().lock();
        for _ in 0..128 {
            output.write_all(&row).unwrap();
        }
        output.flush().unwrap();
        fs::write("synthetic-painted", b"done").unwrap();
    })
}

#[cfg(unix)]
#[path = "bridge_late_child.rs"]
mod late;

pub(super) fn tool_cli(session: Option<&str>, mcp: &str, allowed: &str) {
    assert!(env::var_os("ANTHROPIC_API_KEY").is_none());
    let mut tools = (!allowed.is_empty()).then(|| {
        let mut tool = Helper::start(mcp);
        let listing = tool.request(1, "tools/list", json!({}));
        let alias = listing["result"]["tools"][0]["name"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(allowed, format!("mcp__tools__{alias}"));
        (tool, alias)
    });
    let mut terminal = session.map(|_| terminal_input());
    #[cfg(unix)]
    if let Some(session) = session
        && !io::stdin().is_terminal()
        && env::var_os("FAKE_D2_PROGRAM").is_some()
    {
        late::closing_terminal(session, tools.unwrap(), terminal.unwrap());
        return;
    }
    let mut painter = None;
    let mut mcp_first = false;
    let prompt;
    let mut output: Box<dyn Write> = if let Some(session) = session {
        show_prompt();
        prompt = paste(terminal.as_mut().unwrap());
        assert!(prompt.contains(INPUT));
        exit_on_signal(&prompt);
        painter = prompt.contains("TEST-PAINT").then(paint);
        mcp_first = prompt.contains("TEST-MCP-FIRST");
        let (cwd, path) = transcript_path(session);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut transcript = fs::File::create(path).unwrap();
        writeln!(
            transcript,
            "{}",
            json!({"type":"user","cwd":cwd,"sessionId":session,"message":{"content":prompt}})
        )
        .unwrap();
        #[cfg(unix)]
        if let Some((_, case)) = prompt.split_once("TEST-LATE-") {
            late::run(session, case.trim(), tools.unwrap(), terminal.unwrap());
            return;
        }
        Box::new(transcript)
    } else {
        let line = env::var("FAKE_D2_FIRST").unwrap_or_else(|_| {
            let mut line = String::new();
            io::stdin().lock().read_line(&mut line).unwrap();
            line
        });
        assert!(line.contains(INPUT));
        exit_on_signal(&line);
        prompt = print_text(&line);
        Box::new(io::stdout())
    };
    let assistant = |id: &str, reason: &str, content: Value, tokens: (u32, u32)| {
        let mut record = json!({"type":"assistant","message":{
            "id":id,"type":"message","role":"assistant","model":MODEL,"content":content,
            "stop_reason":reason,"usage":{"input_tokens":tokens.0,"output_tokens":tokens.1}
        }});
        if let Some(session) = session {
            record["sessionId"] = session.into();
        }
        record
    };
    let mut tool_message = "msg_tools";
    if let Some(pattern) = written::pattern(&prompt) {
        match written::reply(
            pattern,
            &prompt,
            session,
            terminal.as_mut(),
            &mut output,
            &assistant,
        ) {
            written::Next::Done => {
                finish_cli(output, session, tools.map(|(tool, _)| tool), terminal);
                return;
            }
            written::Next::SameMessage => tool_message = "msg_written",
            written::Next::NewMessage => {}
            written::Next::Finished => {
                if let Some((tool, _)) = tools.take() {
                    tool.finish();
                }
                std::process::exit(0);
            }
        }
    } else if let Some(answer) = reconstruction(&prompt) {
        let reply = assistant(
            "msg_rebuilt",
            "end_turn",
            json!([{"type":"text","text":answer}]),
            (11, 5),
        );
        writeln!(output, "{reply}").unwrap();
        finish_cli(output, session, tools.map(|(tool, _)| tool), terminal);
        return;
    }
    let (mut tool, alias) = tools.unwrap();
    let tool_input = json!({"item":"synthetic"});
    let mut blocks = Vec::new();
    if matches!(written::pattern(&prompt), Some("MULTI" | "EMPTY")) {
        blocks.push(json!({"type":"text", "text":"Calling lookup now.\n"}));
    }
    blocks.push(json!({"type":"tool_use", "id":"toolu_fake", "name":allowed,"input":tool_input}));
    let mut use_row = assistant(tool_message, "tool_use", json!(blocks), (7, 3));
    match written::pattern(&prompt) {
        Some("CACHE") => {
            written::cache_usage(&mut use_row, (4, 3, 2));
            use_row["message"]["usage"]
                .as_object_mut()
                .unwrap()
                .remove("cache_creation_input_tokens");
        }
        Some("ODD-USAGE") => use_row["message"]["usage"] = json!([]),
        _ => {}
    }
    if !mcp_first {
        writeln!(output, "{use_row}").unwrap();
        output.flush().unwrap();
    }
    let response = tool.request(
        2,
        "tools/call",
        json!({"name":alias,"arguments":tool_input,"_meta":{"claudecode/toolUseId":"toolu_fake"}}),
    );
    assert_eq!(response["result"]["isError"], false, "{response}");
    if mcp_first {
        writeln!(output, "{use_row}\n{use_row}").unwrap();
    }
    if let Some(painter) = painter {
        painter.join().unwrap();
    }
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
    finish_cli(output, session, Some(tool), terminal);
}

fn print_text(line: &str) -> String {
    let row: Value = serde_json::from_str(line).unwrap();
    row["message"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn reconstruction(prompt: &str) -> Option<&'static str> {
    let result = prompt.find("synthetic-result-history")?;
    assert!(prompt[..result].contains("lookup"));
    assert!(prompt[result..].contains("user supplement"));
    Some(if prompt.ends_with("synthetic next question") {
        "answered the ordinary next question"
    } else {
        "reconstructed from user history"
    })
}

fn finish_cli(
    mut output: Box<dyn Write>,
    session: Option<&str>,
    tool: Option<Helper>,
    terminal: Option<impl Read>,
) {
    write_result(&mut output, session);
    if let Some(tool) = tool {
        tool.finish();
    }
    if session.is_none() {
        std::process::exit(0);
    }
    let _ = terminal.unwrap().read(&mut [0]);
}

fn write_result(output: &mut impl Write, session: Option<&str>) {
    let done = if let Some(session) = session {
        json!({"type":"system","subtype":"turn_duration","sessionId":session})
    } else {
        json!({"type":"result","subtype":"success"})
    };
    writeln!(output, "{done}").unwrap();
    output.flush().unwrap();
}

pub(super) fn terminal_input() -> impl Read {
    #[cfg(unix)]
    return io::stdin().lock();
    #[cfg(windows)]
    super::windows_input::Input::open()
}

pub(super) fn show_prompt() {
    assert!(io::stdin().is_terminal() && io::stdout().is_terminal());
    print!("\x1b[2J\x1b[H────────\r\n❯\r\n────────\r\n");
    io::stdout().flush().unwrap();
}

pub(super) fn transcript_path(session: &str) -> (PathBuf, PathBuf) {
    let cwd = env::current_dir().unwrap();
    #[cfg(unix)]
    let cwd = cwd.canonicalize().unwrap();
    let project: String = cwd
        .to_str()
        .unwrap()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    let config = PathBuf::from(env::var_os("CLAUDE_CONFIG_DIR").unwrap());
    let path = config
        .join("projects")
        .join(project)
        .join(format!("{session}.jsonl"));
    (cwd, path)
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

pub(super) fn paste(input: &mut impl Read) -> String {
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
    #[cfg(windows)]
    let text = text.replace("\r\n", "\n");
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
    fn start(config: &str) -> Self {
        let capability = env::var("MOEPIE_CLAUDE_TOOL_CHANNEL").unwrap();
        assert!(!config.contains(&capability));
        let parsed: Value = serde_json::from_str(config).unwrap();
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

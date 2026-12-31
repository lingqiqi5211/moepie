use super::tools::{self, MODEL};
use moepie_core::accounts::claude::{Cli, account_dir};
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, BufRead, IsTerminal, Read, Write},
    net::{Ipv4Addr, TcpStream},
    path::{Path, PathBuf},
    process::ExitCode,
};

const CLAUDE: &str = "d2-synthetic-claude.exe";
const HELPER: &str = "d2-synthetic-opener.exe";
const WITNESS: &str = "d2-process-witness";
pub(super) const FIRST: &str = "d2 synthetic first prompt";
pub(super) const NEXT: &str = "d2 synthetic follow-up";
pub(super) const BLOCK: &str = "d2 synthetic blocked prompt";
pub(super) const QUOTA: &str = "d2 synthetic report usage";
pub(super) const FIRST_REPLY: &str = "d2 synthetic first reply";
pub(super) const NEXT_REPLY: &str = "d2 synthetic follow-up reply";
pub(super) const CUT: &str = "33333333-3333-4333-8333-333333333333";

pub(super) fn install(root: &Path, #[cfg_attr(unix, allow(unused_variables))] print: bool) -> Cli {
    #[cfg(windows)]
    if !print {
        super::windows_input::install(root);
    }
    let exe = env::current_exe().unwrap();
    for name in [CLAUDE, HELPER] {
        fs::copy(&exe, root.join(name)).unwrap();
    }
    Cli {
        root: root.into(),
        executable: root.join(CLAUDE),
        opener: root.join(HELPER),
        security: None,
        loopback: false,
    }
}

pub(super) fn witness_port(root: &Path, port: u16) {
    fs::write(root.join(WITNESS), port.to_string()).unwrap();
}

pub(super) fn dispatch(args: &[OsString]) -> Option<ExitCode> {
    let exe = env::current_exe().unwrap();
    let name = exe.file_name()?.to_str()?;
    if !matches!(name, CLAUDE | HELPER) {
        return None;
    }
    let root = exe.parent().unwrap();
    if name == CLAUDE && args.get(1).is_some_and(|a| a == "/usage") {
        quota_card(root, args);
        return Some(ExitCode::SUCCESS);
    }
    let account = validate_sandbox(root, "claude-reply-");
    if name == CLAUDE {
        let cli = CliArgs::parse(args);
        assert_eq!(!io::stdin().is_terminal(), cli.print);
        assert_eq!(!io::stdout().is_terminal(), cli.print);
        if let Some(mcp) = cli.mcp {
            tools::tool_cli(cli.session, mcp, cli.allowed.unwrap());
        } else {
            conversation(root, &cli, account);
        }
        return Some(ExitCode::SUCCESS);
    }
    if args.first().is_some_and(|a| a == "--terminal-child") {
        let (target, rest) = args[1..].split_first().unwrap();
        assert_eq!(
            Path::new(target).canonicalize().unwrap(),
            root.join(CLAUDE).canonicalize().unwrap()
        );
        assert!(!CliArgs::parse(rest).print);
        return Some(match moepie_core::proc::terminal_child(args).unwrap() {
            Ok(code) => ExitCode::from(code),
            Err(error) => {
                eprintln!("synthetic terminal helper: {error}");
                ExitCode::FAILURE
            }
        });
    }
    assert_eq!(args, ["--claude-tool-child"]);
    Some(match moepie_server::claude_tool_child(args).unwrap() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("synthetic tool helper: {error}");
            ExitCode::FAILURE
        }
    })
}

fn quota_card(root: &Path, args: &[OsString]) {
    assert_eq!(
        args,
        [
            "-p",
            "/usage",
            "--output-format",
            "json",
            "--tools",
            "",
            "--strict-mcp-config",
            "--setting-sources",
            "",
            "--no-session-persistence"
        ]
    );
    let account = validate_sandbox(root, "usage-");
    let mode = fs::read_to_string(root.join("f1a-usage-mode")).unwrap();
    let text = match (account, mode.as_str()) {
        (b'a', "good") => "Current session: 28% used",
        (b'b', "good") => "Current session: 42% used",
        (b'a', "temporary") => "",
        (b'a', "denied") => "401 unauthorized with test-a synthetic-a",
        _ => panic!("unexpected usage invocation"),
    };
    let mut calls = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("f1a-usage-calls"))
        .unwrap();
    writeln!(calls, "{} {mode}", char::from(account)).unwrap();
    println!("{}", json!({"type":"result", "result":text}));
}

fn validate_sandbox(root: &Path, prefix: &str) -> u8 {
    let current = env::current_dir().unwrap().canonicalize().unwrap();
    assert_eq!(
        current.parent().unwrap(),
        root.join(if prefix == "usage-" {
            "claude-accounts"
        } else {
            "v2"
        })
        .canonicalize()
        .unwrap()
    );
    assert!(
        current
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with(prefix)
    );
    let config = PathBuf::from(env::var_os("CLAUDE_CONFIG_DIR").unwrap());
    let auth: Value =
        serde_json::from_slice(&fs::read(config.join(".credentials.json")).unwrap()).unwrap();
    let (account, expected) = match auth["claudeAiOauth"]["accessToken"].as_str() {
        Some("test-a") => (b'a', "me@example.invalid"),
        Some("test-b") => (b'b', "me@example.invalid · b"),
        _ => panic!("unexpected test credentials"),
    };
    assert_eq!(
        config.canonicalize().unwrap(),
        account_dir(root, expected).canonicalize().unwrap()
    );
    assert!(env::var_os("ANTHROPIC_API_KEY").is_none());
    assert!(env::var_os("ANTHROPIC_BASE_URL").is_none());
    account
}

struct CliArgs<'a> {
    print: bool,
    session: Option<&'a str>,
    resume: Option<&'a str>,
    mcp: Option<&'a str>,
    allowed: Option<&'a str>,
}

impl<'a> CliArgs<'a> {
    fn parse(args: &'a [OsString]) -> Self {
        let value = |flag: &str| {
            args.iter()
                .position(|a| a == flag)
                .map(|index| args[index + 1].to_str().unwrap())
        };
        let has = |flag: &str| args.iter().any(|a| a == flag);
        let print = has("-p");
        assert_eq!(value("--tools"), Some(""));
        assert_eq!(value("--model"), Some(MODEL));
        assert_eq!(has("--input-format"), print);
        assert_eq!(has("--output-format"), print);
        if print {
            assert_eq!(value("--input-format"), Some("stream-json"));
            assert_eq!(value("--output-format"), Some("stream-json"));
        }
        let config = value("--mcp-config").unwrap();
        let parsed: Value = serde_json::from_str(config).unwrap();
        let servers = parsed["mcpServers"].as_object().unwrap();
        let mcp = (!servers.is_empty()).then_some(config);
        let session = value("--session-id");
        assert_eq!(session.is_some(), !print || mcp.is_none());
        let resume = value("--resume");
        assert_eq!(has("--fork-session"), resume.is_some());
        assert_eq!(value("--resume-session-at"), resume.map(|_| CUT));
        assert!(resume.is_none() || resume != session);
        Self {
            print,
            session,
            resume,
            mcp,
            allowed: value("--allowedTools"),
        }
    }
}

fn conversation(root: &Path, cli: &CliArgs<'_>, account: u8) {
    let port = fs::read_to_string(root.join(WITNESS))
        .unwrap()
        .parse::<u16>()
        .unwrap();
    assert!(!matches!(port, 0 | 3425 | 3430));
    let mut witness = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    let images = super::images::enabled(root);
    if images {
        assert!(!cli.print);
        super::images::raw_input();
    }
    let mut terminal = (!cli.print).then(tools::terminal_input);
    let prompt = if cli.print {
        let mut line = String::new();
        assert_ne!(io::stdin().lock().read_line(&mut line).unwrap(), 0);
        let message: Value = serde_json::from_str(&line).unwrap();
        message["message"]["content"].clone()
    } else {
        tools::show_prompt();
        if images {
            super::images::receive(root, terminal.as_mut().unwrap(), cli.resume.is_some())
        } else {
            Value::String(tools::paste(terminal.as_mut().unwrap()))
        }
    };
    let text = prompt.to_string();
    if text.contains(QUOTA) {
        use moepie_core::clock::{Clock, SystemClock};
        witness.write_all(&[account]).unwrap();
        witness.set_read_timeout(Some(tools::WAIT)).unwrap();
        let mut ack = [0];
        witness.read_exact(&mut ack).unwrap();
        assert_eq!(ack, [b'!']);
        witness.set_read_timeout(None).unwrap();
        let resets = SystemClock.now().as_second() + 5 * 3600;
        let info = json!({"rateLimitType":"five_hour", "utilization":0.91, "resetsAt":resets});
        if cli.print {
            println!(
                "{}",
                json!({"type":"rate_limit_event", "rate_limit_info":info})
            );
        } else {
            let session = cli.session.unwrap();
            let (cwd, path) = tools::transcript_path(session);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let mut file = fs::File::create_new(path).unwrap();
            let user = json!({"type":"user", "cwd":cwd, "sessionId":session, "message":{"role":"user", "content":prompt}});
            let error = json!({"type":"assistant", "cwd":cwd, "sessionId":session, "isApiErrorMessage":true, "apiErrorStatus":400,
                "apiErrorParams":{"rate_limit_info":info}, "message":{"model":"<synthetic>","content":[{"type":"text","text":"synthetic rate limit"}]}});
            writeln!(file, "{user}\n{error}").unwrap();
            drop(file);
            let _ = witness.read(&mut [0]);
            return;
        }
    }
    if text.contains(BLOCK) {
        assert!(cli.print);
        write_event(
            json!({"type":"message_start", "message": message(Value::Array(vec![]), None, 0)}),
        );
        write_event(
            json!({"type":"content_block_start", "index":0, "content_block":{"type":"text", "text":""}}),
        );
        write_event(
            json!({"type":"content_block_delta", "index":0, "delta":{"type":"text_delta", "text":"synthetic before cancellation"}}),
        );
        // Leave stdout open until the gateway kills the cancelled child.
        let _ = witness.read(&mut [0]);
    } else {
        let reply = if cli.resume.is_some() {
            assert!(text.contains(NEXT), "{text}");
            assert!(
                !text.contains(FIRST) && !text.contains(FIRST_REPLY),
                "{text}"
            );
            NEXT_REPLY
        } else {
            assert!(text.contains(FIRST) && !text.contains(NEXT), "{text}");
            FIRST_REPLY
        };
        write_transcript(cli, prompt, reply);
        if cli.print {
            write_event(
                json!({"type":"message_start", "message": message(Value::Array(vec![]), None, 0)}),
            );
            write_event(
                json!({"type":"content_block_start", "index":0,"content_block":{"type":"text","text":""}}),
            );
            write_event(
                json!({"type":"content_block_delta", "index":0,"delta":{"type":"text_delta","text":reply}}),
            );
            write_event(json!({"type":"content_block_stop", "index":0}));
            write_event(
                json!({"type":"message_delta", "delta":{"stop_reason":"end_turn"}, "usage":{"output_tokens":3}}),
            );
            write_event(json!({"type":"message_stop"}));
            println!(
                "{}",
                json!({"type":"result","subtype":"success","session_id":cli.session})
            );
            io::stdout().flush().unwrap();
        } else {
            // The gateway reaps the interactive child after the completion marker.
            let _ = witness.read(&mut [0]);
        }
    }
}

fn write_event(event: Value) {
    println!("{}", json!({"type":"stream_event", "event":event}));
    io::stdout().flush().unwrap();
}

fn message(content: Value, reason: Option<&str>, output: u32) -> Value {
    json!({"id":"msg_d2_process", "type":"message", "model":MODEL, "role":"assistant", "content":content,
        "stop_reason":reason, "usage":{"input_tokens":7,"output_tokens":output}})
}

fn write_transcript(cli: &CliArgs<'_>, prompt: Value, reply: &str) {
    let session = cli.session.unwrap();
    let (cwd, path) = tools::transcript_path(session);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut transcript = fs::File::create_new(&path).unwrap();
    if let Some(prior) = cli.resume {
        let prior_path = path.with_file_name(format!("{prior}.jsonl"));
        io::copy(&mut fs::File::open(prior_path).unwrap(), &mut transcript).unwrap();
    }
    let mut user = json!({"type":"user", "cwd":cwd, "sessionId":session, "message":{"role":"user", "content":prompt}});
    if !cli.print && prompt.is_array() {
        user["imagePasteIds"] = json!([2, 10]);
    }
    for entry in [
        user,
        json!({"type":"assistant", "cwd":cwd, "sessionId":session,"uuid":CUT,
            "message":message(json!([{"type":"text", "text":reply}]), Some("end_turn"), 3)}),
        json!({"type":"system", "subtype":"turn_duration", "sessionId":session}),
    ] {
        writeln!(transcript, "{entry}").unwrap();
    }
}

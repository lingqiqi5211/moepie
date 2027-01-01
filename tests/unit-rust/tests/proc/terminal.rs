use super::{Family, SOON, TestSandbox};
use moepie_core::{
    accounts::{
        AccountKey, Library,
        claude::{Claude, Location, Purpose, View},
    },
    clock::SystemClock,
    proc::{CLAUDE_TOOL_CHANNEL_ENV, Command, terminal_child},
};
use serde_json::json;
use std::{
    env,
    io::{self, IsTerminal, Read, Write},
    net::TcpStream,
    sync::Arc,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    time::timeout,
};

pub(super) fn helper() -> ! {
    #[cfg(windows)]
    moepie_core::proc::restrict_dll_search().unwrap();
    let args = [
        "--terminal-child".into(),
        env::current_exe().unwrap().into_os_string(),
        "terminal::synthetic_terminal_program".into(),
        "--exact".into(),
        "--nocapture".into(),
    ];
    match terminal_child(&args).unwrap() {
        Ok(code) => std::process::exit(code.into()),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}

#[test]
fn synthetic_terminal_program() {
    let scenario = match std::fs::read_to_string("terminal-case") {
        Ok(scenario) => scenario,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => panic!("cannot read synthetic terminal scenario: {error}"),
    };
    let (case, address) = scenario.split_once(' ').unwrap();
    assert!(io::stdin().is_terminal());
    assert!(io::stdout().is_terminal());
    assert!(io::stderr().is_terminal());
    assert!(env::var_os("CARGO_MANIFEST_DIR").is_none());
    assert_eq!(
        env::var(CLAUDE_TOOL_CHANNEL_ENV).unwrap(),
        "synthetic-private-channel"
    );
    #[cfg(windows)]
    {
        assert!(env::var_os("ANTHROPIC_API_KEY").is_none());
        assert!(env::var_os("MOEPIE_TEST_ROLE").is_none());
    }
    assert_eq!(
        std::fs::read_to_string("terminal-directory").unwrap(),
        "isolated"
    );
    match case {
        "dialogue" => dialogue(),
        "early" | "blocked" | "closed" => family(case, address),
        _ => panic!("unexpected terminal case"),
    }
}

fn dialogue() {
    #[cfg(unix)]
    assert!(std::fs::File::open("/dev/tty").unwrap().is_terminal());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let attempt = std::process::Command::new(env::current_exe().unwrap())
            .args(["helper_program", "--exact", "--nocapture"])
            .env_remove("MOEPIE_TEST_ROLE")
            .creation_flags(CREATE_BREAKAWAY_FROM_JOB)
            .spawn();
        match attempt {
            Ok(mut escaped) => {
                let _ = escaped.wait();
                panic!("synthetic terminal process could leave the job");
            }
            Err(error) => assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}"),
        }
    }
    println!("synthetic-ready");
    let mut input = String::new();
    io::stdin().read_line(&mut input).unwrap();
    assert_eq!(input.trim(), "synthetic input");
    println!("synthetic-answer");
}

fn family(case: &str, address: &str) {
    // Connect in a known order so the test can wait for the wrapper's exit.
    println!("synthetic-family");
    let mut line = TcpStream::connect(address).unwrap();
    let mut command = std::process::Command::new(env::current_exe().unwrap());
    command
        .args(["helper_program", "--exact", "--nocapture"])
        .env("MOEPIE_TEST_ROLE", format!("child {address}"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // The descendant stays in the Job without keeping the console alive.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    // The supervisor reaps the descendant after this program exits or blocks.
    let _leaf = command.spawn().unwrap();
    line.read_exact(&mut [0]).unwrap();
    if case == "closed" {
        println!("synthetic output after pipe closure");
        // Exceed both pipe buffers before acknowledging the write. A relay
        // that unregisters its reader on BrokenPipe must fail this case.
        let mut stdout = io::stdout().lock();
        for _ in 0..64 {
            stdout.write_all(&[b'x'; 8192]).unwrap();
        }
        stdout.flush().unwrap();
        line.write_all(b"W").unwrap();
    }
    if matches!(case, "blocked" | "closed") {
        let mut stdout = io::stdout().lock();
        loop {
            stdout.write_all(&[b'x'; 8192]).unwrap();
        }
    }
    std::process::exit(7);
}

fn terminal(home: &TestSandbox, case: &str, address: &str) -> Command {
    std::fs::write(home.path("terminal-directory"), "isolated").unwrap();
    std::fs::write(home.path("terminal-case"), format!("{case} {address}")).unwrap();
    home.helper(&format!("pty-{case} {address}"))
        .env("ANTHROPIC_API_KEY", "synthetic-must-not-cross-terminal")
        .env(CLAUDE_TOOL_CHANNEL_ENV, "synthetic-private-channel")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
}

// ConPTY can wait for the cursor position and device attributes before
// starting the child. Like the gateway, answer before waiting for a newline.
async fn terminal_marker(
    input: &mut (impl tokio::io::AsyncWrite + Unpin),
    output: &mut (impl tokio::io::AsyncRead + Unpin),
    marker: &[u8],
) {
    let mut seen = Vec::new();
    let mut lines = 0;
    while seen.len() < 8192 && lines < 32 {
        let byte = output
            .read_u8()
            .await
            .expect("terminal closed before marker");
        seen.push(byte);
        if seen.ends_with(marker) {
            return;
        }
        if seen.ends_with(b"\x1b[6n") {
            input.write_all(b"\x1b[1;1R").await.unwrap();
        } else if seen.ends_with(b"\x1b[c") || seen.ends_with(b"\x1b[0c") {
            input.write_all(b"\x1b[?1;2c").await.unwrap();
        }
        lines += usize::from(byte == b'\n');
    }
    panic!("missing terminal marker {marker:?} in {seen:?}");
}

#[tokio::test]
async fn terminal_fixture_answers_split_queries_before_the_program_starts() {
    let (mut peer, terminal) = tokio::io::duplex(1);
    let (mut output, mut input) = tokio::io::split(terminal);
    let before_start = async {
        for (query, reply) in [
            (&b"\x1b[6n"[..], &b"\x1b[1;1R"[..]),
            (b"\x1b[c", b"\x1b[?1;2c"),
            (b"\x1b[0c", b"\x1b[?1;2c"),
        ] {
            peer.write_all(query).await.unwrap();
            let mut received = vec![0; reply.len()];
            peer.read_exact(&mut received).await.unwrap();
            assert_eq!(received, reply);
        }
        peer.write_all(b"ready").await.unwrap();
    };
    timeout(std::time::Duration::from_secs(2), async {
        tokio::join!(
            before_start,
            terminal_marker(&mut input, &mut output, b"ready")
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn terminal_supplies_a_real_terminal_and_preserves_its_environment() {
    let home = TestSandbox::new();
    let mut child = terminal(&home, "dialogue", "-").spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut diagnostics = BufReader::new(child.stderr.take().unwrap()).lines();
    timeout(SOON, async {
        let dialogue = async {
            terminal_marker(&mut input, &mut output, b"synthetic-ready").await;
            input.write_all(b"synthetic input\r").await.unwrap();
            terminal_marker(&mut input, &mut output, b"synthetic-answer").await;
            assert!(child.wait().await.unwrap().success());
        };
        tokio::pin!(dialogue);
        tokio::select! {
            () = &mut dialogue => {},
            message = diagnostics.next_line() => {
                assert_eq!(message.unwrap(), None, "terminal helper wrote a diagnostic");
                dialogue.await;
            }
        }
        assert_eq!(diagnostics.next_line().await.unwrap(), None);
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_cancellation_reaps_descendants_even_if_the_wrapper_exited_or_output_blocked() {
    for case in ["early", "blocked", "closed"] {
        let home = TestSandbox::new();
        let mut family = Family::new();
        let address = family.address();
        assert!(!matches!(address.port(), 3425 | 3430));
        let (claude, key) = account(&home);
        let run = claude.prepare_run(&key, Purpose::Reply).await.unwrap();
        let mut child = run
            .apply(terminal(&home, case, &address.to_string()))
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        // Stop reading before releasing the two connections. The blocked
        // case must still fill its output pipe while the lease is held.
        let mut output = BufReader::new(child.stdout.take().unwrap());
        timeout(
            SOON,
            terminal_marker(
                child.stdin.as_mut().unwrap(),
                &mut output,
                b"synthetic-family",
            ),
        )
        .await
        .unwrap();
        if case == "closed" {
            drop(child.stdin.take());
            drop(output);
        }
        tokio::task::block_in_place(|| {
            family.meet_since(started);
            if case == "closed" {
                let mut written = [0];
                family.lines[0].read_exact(&mut written).unwrap();
                assert_eq!(written, *b"W", "terminal must write after both pipes close");
            }
        });
        let mut handovers = claude.handovers();
        let switch = tokio::spawn({
            let (claude, key) = (claude.clone(), key.clone());
            async move { claude.switch(&key).await }
        });
        assert_eq!(timeout(SOON, handovers.recv()).await.unwrap().unwrap(), key);
        assert!(!switch.is_finished(), "switch passed the live lease");
        if case == "early" {
            Family::assert_closed(&mut family.lines[0]);
        }
        let status = timeout(
            SOON,
            child.stop_claude(std::time::Duration::from_millis(50)),
        )
        .await
        .unwrap()
        .unwrap();
        if case == "closed" {
            assert!(
                !status.success(),
                "the live terminal helper must be stopped"
            );
            // The helper owns both pump threads. Waiting for the helper and
            // its last diagnostic writer catches a surviving process or a
            // pipe handle inherited past the end of the supervised job.
            let mut diagnostics = Vec::new();
            let mut stderr = child.stderr.take().unwrap();
            timeout(SOON, stderr.read_to_end(&mut diagnostics))
                .await
                .expect("helper pipe still open after stop")
                .unwrap();
            assert!(diagnostics.is_empty(), "helper failed: {diagnostics:?}");
            assert_eq!(child.wait().await.unwrap(), status);
        }
        family.assert_gone();
        assert!(
            !switch.is_finished(),
            "switch passed before the run finished"
        );
        run.finish(false).await.unwrap();
        timeout(SOON, switch).await.unwrap().unwrap().unwrap();
    }
}

fn account(home: &TestSandbox) -> (Claude, AccountKey) {
    let root = home.home();
    let default = home.path("claude-config");
    std::fs::create_dir(&default).unwrap();
    let key = AccountKey {
        provider: "claude".into(),
        id: "synthetic-seat".into(),
    };
    let rows = json!([{
        "id":key.id,"agent":"claude","user":"terminal@example.invalid","on":true,"plan":"pro",
        "auth":{"claudeAiOauth":{"accessToken":"synthetic-access","refreshToken":"synthetic-refresh","expiresAt":100,"subscriptionType":"pro"}},
        "profile":{"accountUuid":"synthetic-account","emailAddress":"terminal@example.invalid"}
    }]);
    std::fs::write(home.path("logins.json"), serde_json::to_vec(&rows).unwrap()).unwrap();
    let clock = Arc::new(SystemClock);
    let library = Library::new(root, clock.clone(), vec![Arc::new(View::default())]).unwrap();
    let location = Location::home(root, Some(&default), None).unwrap();
    (
        Claude::new(Arc::new(library), location, clock).unwrap(),
        key,
    )
}

#[cfg(windows)]
#[test]
fn terminal_refuses_an_unsupervised_wsl_process() {
    let args = ["--terminal-child".into(), "wsl.exe".into()];
    assert_eq!(
        terminal_child(&args).unwrap().unwrap_err().kind(),
        io::ErrorKind::Unsupported
    );
}

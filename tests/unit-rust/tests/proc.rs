use std::{
    io::{ErrorKind, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

use moepie_unit_tests::{TestSandbox, role};

const SOON: Duration = Duration::from_secs(20);

#[cfg(any(unix, windows))]
#[path = "proc/terminal.rs"]
mod terminal;
#[cfg(unix)]
#[path = "proc/version.rs"]
mod version;

/// What the test program does when `helper` starts it again: `parent` starts a
/// `child`, and both connect to the test, which so sees each of them end.
#[test]
#[expect(clippy::zombie_processes, reason = "leaving it behind is the point")]
fn helper_program() {
    let Some(role) = role() else { return };
    let (what, address) = role.split_once(' ').unwrap();
    #[cfg(any(unix, windows))]
    if what.starts_with("pty-") {
        terminal::helper();
    }
    let connect = || TcpStream::connect(address).unwrap();
    let forever = || -> ! {
        loop {
            thread::park();
        }
    };
    match what {
        "child" => {
            let _line = connect();
            forever();
        }
        "parent" | "parent-that-ends" => {
            // as a program that isn't moepie would, with its output passed on
            let _child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["helper_program", "--exact", "--nocapture"])
                .env("MOEPIE_TEST_ROLE", format!("child {address}"))
                .spawn()
                .unwrap();
            let mut line = connect();
            // the test answers once both are connected
            line.read_exact(&mut [0]).unwrap();
            if what == "parent" {
                forever();
            }
        }
        "read-eof" => {
            assert_eq!(std::io::stdin().read(&mut [0]).unwrap(), 0);
        }
        "print" => {
            println!("home={}", std::env::var("HOME").unwrap());
            println!("leak={:?}", std::env::var("CARGO_MANIFEST_DIR"));
            eprintln!("to stderr");
            std::process::exit(3);
        }
        other => panic!("no such role: {other}"),
    }
}

/// The connections of a parent and its child.
struct Family {
    listener: TcpListener,
    lines: Vec<TcpStream>,
}

impl Family {
    fn new() -> Self {
        Self {
            listener: TcpListener::bind("127.0.0.1:0").unwrap(),
            lines: Vec::new(),
        }
    }

    fn address(&self) -> SocketAddr {
        self.listener.local_addr().unwrap()
    }

    fn meet(&mut self) {
        self.meet_since(Instant::now());
    }

    fn meet_since(&mut self, start: Instant) {
        self.listener.set_nonblocking(true).unwrap();
        while self.lines.len() < 2 {
            match self.listener.accept() {
                Ok((line, _)) => {
                    line.set_nonblocking(false).unwrap();
                    line.set_read_timeout(Some(SOON)).unwrap();
                    self.lines.push(line);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    assert!(start.elapsed() < SOON, "{} of 2 came", self.lines.len());
                    thread::sleep(Duration::from_millis(2));
                }
                Err(e) => panic!("{e}"),
            }
        }
        for line in &mut self.lines {
            line.write_all(b".").unwrap();
        }
    }

    fn assert_gone(&mut self) {
        for line in &mut self.lines {
            Self::assert_closed(line);
        }
    }

    fn assert_closed(line: &mut TcpStream) {
        match line.read_to_end(&mut Vec::new()) {
            Ok(0) => {}
            Err(e) if e.kind() == ErrorKind::ConnectionReset => {}
            other => panic!("one of them is still running: {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn killing_a_command_ends_what_it_started() {
    let home = TestSandbox::new();
    let mut family = Family::new();
    let mut parent = home
        .helper(&format!("parent {}", family.address()))
        .spawn()
        .unwrap();
    family.meet();
    assert!(!parent.kill().await.unwrap().success());
    family.assert_gone();
    assert!(!parent.wait().await.unwrap().success(), "asked again");
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_a_command_ends_what_it_started() {
    let home = TestSandbox::new();
    let mut family = Family::new();
    let parent = home
        .helper(&format!("parent {}", family.address()))
        .spawn()
        .unwrap();
    family.meet();
    drop(parent);
    family.assert_gone();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_that_ends_leaves_nothing_running() {
    let home = TestSandbox::new();
    let mut family = Family::new();
    let mut parent = home
        .helper(&format!("parent-that-ends {}", family.address()))
        .spawn()
        .unwrap();
    family.meet();
    assert!(parent.wait().await.unwrap().success());
    family.assert_gone();
}

#[tokio::test(flavor = "multi_thread")]
async fn output_ends_with_the_command_though_its_child_holds_the_pipe() {
    let home = TestSandbox::new();
    let mut family = Family::new();
    let command = home.helper(&format!("parent-that-ends {}", family.address()));
    let output = tokio::spawn(command.output(SOON));
    tokio::task::block_in_place(|| family.meet());
    assert!(output.await.unwrap().unwrap().status.success());
    family.assert_gone();
}

#[tokio::test(flavor = "multi_thread")]
async fn output_past_its_limit_ends_the_whole_tree() {
    let home = TestSandbox::new();
    let mut family = Family::new();
    let command = home.helper(&format!("parent {}", family.address()));
    let output = tokio::spawn(command.output(Duration::from_secs(2)));
    tokio::task::block_in_place(|| family.meet());
    assert_eq!(
        output.await.unwrap().unwrap_err().kind(),
        ErrorKind::TimedOut
    );
    family.assert_gone();
}

#[tokio::test]
async fn output_gives_both_streams_the_status_and_the_sandbox() {
    let home = TestSandbox::new();
    // cargo sets it for this process
    assert!(std::env::var("CARGO_MANIFEST_DIR").is_ok());
    let output = home.helper("print -").output(SOON).await.unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert!(
        stdout.contains(&format!("home={}", home.home().display())),
        "{stdout}"
    );
    assert!(stdout.contains("leak=Err(NotPresent)"), "{stdout}");
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("to stderr")
    );
}

#[tokio::test]
async fn output_closes_a_pipe_the_caller_cannot_write_to() {
    let home = TestSandbox::new();
    let output = home
        .helper("read-eof -")
        .stdin(std::process::Stdio::piped())
        .output(Duration::from_secs(5))
        .await
        .unwrap();
    assert!(output.status.success());
}

#[tokio::test]
async fn a_missing_program_is_an_error() {
    let error = moepie_core::proc::Command::new("moepie-no-such-program")
        .spawn()
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
}

#[cfg(unix)]
#[tokio::test]
async fn stopping_lets_a_command_clean_up_and_kills_one_that_will_not() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    for (on_term, clean) in [("echo cleaned > done; exit 7", true), ("", false)] {
        let home = TestSandbox::new();
        let script = format!("trap '{on_term}' TERM; echo ready; while :; do sleep 0.01; done");
        let mut child = home
            .command("/bin/sh")
            .args(["-c", &script])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .await
            .unwrap();
        let grace = if clean {
            SOON
        } else {
            Duration::from_millis(100)
        };
        let status = child.stop(grace).await.unwrap();
        assert_eq!(status.code(), clean.then_some(7));
        assert_eq!(home.path("done").exists(), clean);
    }
}

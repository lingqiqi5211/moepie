use super::*;
use std::{env, path::Path, process};

const FIXTURE: &str = "proc::wsl_supervisor::tests::guest_fixture";
const ROOT: &str = "MOEPIE_TEST_WSL_SUPERVISOR_ROOT";
const ROLE: &str = "MOEPIE_TEST_WSL_SUPERVISOR_ROLE";
const CASE: &str = "MOEPIE_TEST_WSL_SUPERVISOR_CASE";

fn fixture(root: &Path, scenario: &str, role: &str) -> Command {
    Command::new(env::current_exe().unwrap())
        .env_clear()
        .current_dir(root)
        .env(ROOT, root)
        .env(CASE, scenario)
        .env(ROLE, role)
        .args(["--exact", FIXTURE, "--nocapture"])
}

#[tokio::test]
async fn guest_reaps_a_detached_child_after_the_launcher_exits() {
    verify("exits").await;
}

#[tokio::test]
async fn guest_cancellation_reaps_a_blocked_launcher_and_its_detached_child() {
    verify("blocks").await;
}

#[tokio::test]
async fn guest_allows_slow_term_cleanup_before_forcing_a_detached_child() {
    verify("slow-cleanup").await;
}

async fn verify(scenario: &str) {
    let root = tempfile::Builder::new()
        .prefix("d2-wsl-supervisor-")
        .tempdir()
        .unwrap();
    fs::write(root.path().join("synthetic"), b"guest fixture").unwrap();
    let result = fixture(root.path(), scenario, "supervisor")
        .output(Duration::from_secs(10))
        .await
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("guest tree empty"));
}

#[test]
fn guest_fixture() {
    let Some(root) = env::var_os(ROOT) else {
        return;
    };
    let root = std::path::PathBuf::from(root).canonicalize().unwrap();
    assert_eq!(env::current_dir().unwrap(), root);
    assert_eq!(fs::read(root.join("synthetic")).unwrap(), b"guest fixture");
    let scenario = env::var(CASE).unwrap();
    match env::var(ROLE).unwrap().as_str() {
        "supervisor" => supervise(&root, &scenario),
        "launcher" => {
            let mut worker = fixture(&root, &scenario, "detached").0.into_std();
            #[expect(
                clippy::zombie_processes,
                reason = "the supervisor must adopt and reap this child after the launcher exits"
            )]
            let _child = worker
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            wait_for("detached child ready", || root.join("detached").is_file());
            if scenario == "exits" {
                process::exit(23);
            }
            let (runtime, mut term) = ignore_term();
            fs::write(root.join("launcher-ready"), b"TERM registered").unwrap();
            if scenario == "slow-cleanup" {
                assert_eq!(runtime.block_on(term.recv()), Some(()));
                thread::sleep(Duration::from_millis(1250));
                fs::write(root.join("launcher-cleaned"), b"clean").unwrap();
            } else {
                thread::sleep(Duration::from_secs(8));
            }
        }
        "detached" => {
            assert_eq!(nix::unistd::setsid().unwrap(), nix::unistd::getpid());
            let (_runtime, _term) = ignore_term();
            fs::write(root.join("detached"), b"session leader").unwrap();
            thread::sleep(Duration::from_secs(8));
        }
        _ => panic!("unexpected guest fixture role"),
    }
}

fn supervise(root: &Path, scenario: &str) {
    let mut reaper = Supervisor::enter().unwrap();
    let _pipes = reaper.start(fixture(root, scenario, "launcher")).unwrap();
    wait_for("detached child ready", || root.join("detached").is_file());
    if scenario == "exits" {
        wait_for("launcher exit", || reaper.exited().unwrap());
    } else {
        wait_for("launcher TERM handler ready", || {
            root.join("launcher-ready").is_file()
        });
        assert!(
            !reaper.exited().unwrap(),
            "launcher exited before cancellation"
        );
    }
    let grace = Duration::from_millis(100);
    let started = Instant::now();
    let status = if scenario == "slow-cleanup" {
        super::super::wsl_guest::reap_tree(&mut reaper)
    } else {
        reaper.stop(grace, Duration::from_secs(4))
    }
    .unwrap()
    .unwrap();
    assert!(
        started.elapsed() >= grace,
        "detached child should resist TERM"
    );
    if scenario == "exits" {
        assert!(
            matches!(status, WaitStatus::Exited(_, 23)),
            "launcher status: {status:?}"
        );
    } else if scenario == "slow-cleanup" {
        assert!(
            matches!(status, WaitStatus::Exited(_, 0)),
            "launcher status: {status:?}"
        );
        assert_eq!(fs::read(root.join("launcher-cleaned")).unwrap(), b"clean");
        assert!(
            started.elapsed() >= Duration::from_secs(5),
            "detached child resisted TERM"
        );
    } else {
        assert!(
            matches!(status, WaitStatus::Signaled(_, Signal::SIGKILL, _)),
            "launcher status after cancellation with both TERM handlers ready: {status:?}"
        );
    }
    assert!(wait(None).unwrap() == Wait::Empty);
    assert!(Supervisor::enter().is_err());
    println!("guest tree empty");
}

fn ignore_term() -> (tokio::runtime::Runtime, tokio::signal::unix::Signal) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .unwrap();
    let term = {
        let _guard = runtime.enter();
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap()
    };
    (runtime, term)
}

fn wait_for(state: &str, mut ready: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(3);
    while !ready() {
        assert!(
            Instant::now() < until,
            "guest fixture did not reach {state}"
        );
        thread::sleep(POLL);
    }
}

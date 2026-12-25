use moepie_server::outbound::{Clients, SendError};
use reqwest::{Method, Request};
use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

// Run manually in the exclusive timing slot on Linux or Windows with mirrored WSL.
#[tokio::test]
#[ignore = "real TCP keepalive measurement on a socket that discards all probes"]
async fn tcp_blackhole() {
    let mut command = if cfg!(windows) {
        let mut c = Command::new("wsl.exe");
        c.args(["-e", "python3"]);
        c
    } else {
        Command::new("python3")
    };
    let mut child = command
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .arg("../support/live_blackhole.py")
        .stdout(Stdio::piped())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let port = lines.next().unwrap().unwrap().parse::<u16>().unwrap();
    assert!(!matches!(port, 3425 | 3430));
    let request = Request::new(
        Method::GET,
        format!("http://127.0.0.1:{port}/").parse().unwrap(),
    );
    let start = Instant::now();
    let pool = Clients::new("direct");
    let result = tokio::time::timeout(Duration::from_secs(48), pool.send(request, None)).await;
    let elapsed = start.elapsed();
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    assert_eq!(lines.next().unwrap().unwrap(), "dropping");
    eprintln!(
        "{} TCP blackhole: {elapsed:?} {result:?}",
        std::env::consts::OS
    );
    assert_eq!(
        result.unwrap().unwrap_err(),
        if cfg!(windows) {
            SendError::Network
        } else {
            SendError::Timeout
        }
    );
    assert!((15..45).contains(&elapsed.as_secs()));
}

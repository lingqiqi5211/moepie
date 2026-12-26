use crate::support::*;
use axum::http::request::Parts;
use moepie_server::{
    handover::{Answer, Busy, Restart, Restarting},
    serve::{Connection, Server, from_here},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, atomic::AtomicUsize};

/// Stands in for the guard's verdict.
fn local(parts: &Parts) -> bool {
    parts
        .extensions
        .get::<Connection>()
        .is_some_and(|c| from_here(c.peer.ip(), c.local.ip()))
        && !parts.headers.contains_key("x-forwarded-for")
}
fn serve(restart: &Restart, local: fn(&Parts) -> bool) -> Running {
    let server = Server::open(restart.clone().routes(local), options()).unwrap();
    Running::run(server, Arc::new(AtomicUsize::new(0)))
}
async fn ask(server: &Running, host: &str, headers: &str, body: &str) -> (u16, Value) {
    let mut client = Client::to(server.at).await;
    let length = body.len();
    let request = format!(
        "POST /v1/magpie/restart HTTP/1.1\r\nHost: {host}\r\n{headers}Content-Length: {length}\r\n\r\n{body}"
    );
    client.send(&request).await;
    let reply = within(client.reply()).await;
    let body = serde_json::from_str(&reply.body).unwrap_or(Value::Null);
    (reply.status, body)
}

#[tokio::test]
async fn only_a_program_on_this_computer_may_ask() {
    let restart = Restart::default();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let note = asked.clone();
    restart.register(move |version| {
        note.lock().unwrap().push(version.to_owned());
        Answer {
            state: Restarting::Restarting,
            handover: true,
            busy: None,
        }
    });
    let server = serve(&restart, local);
    let body = r#"{"version":"v0.2.9"}"#;
    for (host, headers) in [
        ("127.0.0.1", "Origin: https://evil.example\r\n"),
        ("127.0.0.1", "Origin: null\r\n"),
        ("127.0.0.1", "Origin: http://localhost:5173\r\n"),
        ("127.0.0.1", "Sec-Fetch-Site: same-origin\r\n"),
        ("127.0.0.1", "Sec-Fetch-Mode: cors\r\n"),
        ("127.0.0.1", "User-Agent: Mozilla/5.0 Safari/605\r\n"),
        ("127.0.0.1", "X-Forwarded-For: 203.0.113.9\r\n"),
        ("127.0.0.1", "Host: localhost\r\n"),
        ("rebind.attacker.example", ""),
        ("wails.localhost", ""),
        ("192.168.1.10", ""),
        ("", ""),
    ] {
        let (status, reply) = ask(&server, host, headers, body).await;
        assert_eq!(status, 403, "{host} {headers}");
        assert_eq!(reply["error"]["type"], "permission_error");
    }
    // The address in the request line counts as well.
    let mut client = Client::to(server.at).await;
    client
        .send("POST http://evil.example/v1/magpie/restart HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}")
        .await;
    assert_eq!(within(client.reply()).await.status, 403);
    assert!(asked.lock().unwrap().is_empty());
    let version = env!("CARGO_PKG_VERSION");
    for host in [
        "127.0.0.1:3425",
        "localhost:3425",
        "LOCALHOST",
        "[::1]:3425",
    ] {
        let agent = "User-Agent: Go-http-client/1.1\r\n";
        let reply = ask(&server, host, agent, body).await;
        let want = json!({"state":"restarting","version":version,"handover":true});
        assert_eq!(reply, (200, want), "{host}");
    }
    assert_eq!(*asked.lock().unwrap(), ["v0.2.9"; 4]);
}

#[tokio::test]
async fn no_user_info_in_either_authority() {
    let server = serve(&Restart::default(), local);
    let (status, _) = ask(&server, "user@localhost:4555", "", "{}").await;
    assert_eq!(status, 403);
    let mut client = Client::to(server.at).await;
    client.send("POST http://user@127.0.0.1/v1/magpie/restart HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n").await;
    assert_eq!(within(client.reply()).await.status, 403);
    assert_eq!(ask(&server, "[::ffff:127.0.0.1]", "", "{}").await.0, 200);
}

#[tokio::test]
async fn a_second_user_agent_also_counts() {
    let server = serve(&Restart::default(), local);
    let agents = "User-Agent: cli\r\nUser-Agent: Mozilla/5.0\r\n";
    let (status, reply) = ask(&server, "localhost", agents, "{}").await;
    assert_eq!(status, 403);
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("web page")
    );
}

#[tokio::test]
async fn no_verdict_from_the_guard_is_a_refusal() {
    let server = serve(&Restart::default(), |_| false);
    let (status, _) = ask(&server, "127.0.0.1", "", "{}").await;
    assert_eq!(status, 403);
}

#[tokio::test]
async fn without_a_restarter_it_says_so() {
    let restart = Restart::default();
    let server = serve(&restart, local);
    let version = env!("CARGO_PKG_VERSION");
    let unsupported = json!({"state":"unsupported","version":version});
    let reply = ask(&server, "127.0.0.1", "", "{}").await;
    assert_eq!(reply, (200, unsupported.clone()));
    restart.register(|_| Answer {
        state: Restarting::Waiting,
        handover: false,
        busy: Some(Busy {
            requests: 2,
            tools: 1,
        }),
    });
    let waiting = json!({"state":"waiting","version":version,"busy":{"requests":2,"tools":1}});
    assert_eq!(ask(&server, "127.0.0.1", "", "{}").await, (200, waiting));
    restart.clear();
    let reply = ask(&server, "127.0.0.1", "", "{}").await;
    assert_eq!(reply, (200, unsupported));
}

#[tokio::test]
async fn an_unreadable_version_is_an_empty_one() {
    let restart = Restart::default();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let note = asked.clone();
    restart.register(move |version| {
        note.lock().unwrap().push(version.to_owned());
        Answer {
            state: Restarting::Current,
            handover: false,
            busy: None,
        }
    });
    let server = serve(&restart, local);
    let long = format!(r#"{{"version":"{}"}}"#, "9".repeat(5000));
    for body in ["", "{broken", r#"{"version":7}"#, &long] {
        let (status, reply) = ask(&server, "127.0.0.1", "", body).await;
        assert_eq!((status, &reply["state"]), (200, &json!("current")));
    }
    // One value is read, whatever follows it.
    ask(&server, "127.0.0.1", "", r#"{"version":"1"} rest"#).await;
    assert_eq!(*asked.lock().unwrap(), ["", "", "", "", "1"]);
}

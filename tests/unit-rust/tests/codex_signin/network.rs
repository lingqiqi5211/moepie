use super::*;
#[path = "network/grants.rs"]
mod grants;
use axum::{
    Router,
    http::{StatusCode, Uri},
    routing::post,
};
use moepie_core::accounts::codex::Auth;
use moepie_server::signin::codex::{ChatGpt, Reason};
use std::{
    future::IntoFuture, net::SocketAddr, path::Path, process::Stdio, sync::Mutex, time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::TcpListener,
    time::{sleep, timeout},
};
const LIMIT: Duration = Duration::from_secs(30);
struct Vendor {
    addr: SocketAddr,
    calls: Arc<Mutex<Vec<(String, String)>>>,
}
impl Vendor {
    async fn serve(replies: Vec<(u16, Value)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let log = calls.clone();
        let replies = Arc::new(replies);
        let app = Router::new().fallback(post(move |uri: Uri, body: String| {
            let mut log = log.lock().unwrap();
            let i = log.len();
            log.push((uri.path().to_owned(), body));
            let (status, body) = replies.get(i).cloned().unwrap_or((500, Value::Null));
            async move { (StatusCode::from_u16(status).unwrap(), body.to_string()) }
        }));
        tokio::spawn(axum::serve(listener, app).into_future());
        Self { addr, calls }
    }
}
fn host(root: &Path, addr: SocketAddr, port: u16) -> (Arc<ChatGpt>, Arc<Runtime>) {
    let local = Codex::isolated(root, root.join(".codex"), None);
    let rt = Arc::new(Runtime::with_codex(root, Arc::new(SystemClock), local.clone()).unwrap());
    let adapter = ChatGpt::fixture(local, Arc::new(SystemClock), addr, port).unwrap();
    (Arc::new(adapter), rt)
}
fn previous() -> moepie_core::logins::Observed {
    Auth::parse(auth("ws-one", "first").to_string().as_bytes())
        .unwrap()
        .observed()
        .unwrap()
}
fn initial(h: &TestSandbox) {
    put(h, ".codex", auth("ws-one", "first"));
    let rows = json!([{"agent":"codex","id":"one","user":"A","auth":auth("ws-one","before")}]);
    fs::write(h.path("logins.json"), rows.to_string()).unwrap();
}
fn rotated() -> (u16, Value) {
    (
        200,
        json!({"access_token":"fresh","refresh_token":"fresh-r"}),
    )
}
#[tokio::test]
async fn rotate_once_across_waiters_and_keep_current_on_permanent_failure() {
    let h = home();
    initial(&h);
    let vendor = Vendor::serve(vec![
        rotated(),
        (401, json!({"error":{"code":"refresh_token_reused"}})),
    ])
    .await;
    let port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (adapter, rt) = host(h.home(), vendor.addr, port);
    let renew = adapter.renewals(rt);
    let mut waiters = vec![];
    for _ in 0..16 {
        let host = renew.clone();
        waiters.push(tokio::spawn(async move {
            host.renew_for(key("one"), previous(), Reason::Scheduled)
                .await
        }));
    }
    for task in waiters {
        assert_eq!(task.await.unwrap().unwrap().access.0, b"fresh");
    }
    let now = read(&h, ".codex/auth.json");
    assert_eq!(now["tokens"]["refresh_token"], "fresh-r");
    assert_eq!(read(&h, "logins.json")[0]["auth"], now);
    let auth = Auth::parse(now.to_string().as_bytes()).unwrap();
    for _ in 0..2 {
        assert!(matches!(
            renew.renew(key("one"), auth.observed().unwrap()).await,
            Err(Error::Refused)
        ));
    }
    renew.shutdown().await;
    assert_eq!(read(&h, ".codex/auth.json"), now);
    let calls = vendor.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    let body: Value = serde_json::from_str(&calls[0].1).unwrap();
    assert_eq!(calls[0].0, "/oauth/token");
    assert_eq!(body["refresh_token"], "rotate-first");
    assert_eq!(body["refresh_reason"], "scheduled");
    assert_eq!(body.as_object().unwrap().len(), 4);
}
pub(super) fn worker(role: &str) {
    assert!(matches!(role, "left" | "right"));
    let root = std::env::current_dir().unwrap();
    let addr: SocketAddr = fs::read_to_string("fixture-socket")
        .unwrap()
        .parse()
        .unwrap();
    let (adapter, rt) = host(&root, addr, addr.port());
    let renew = adapter.renewals(rt);
    fs::write(format!("{role}.ready"), []).unwrap();
    let mut go = String::new();
    std::io::stdin().read_line(&mut go).unwrap();
    if go != "go\n" {
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            let result = renew.renew(key("one"), previous()).await.unwrap();
            assert_eq!(result.access.0, b"fresh");
            renew.shutdown().await;
        });
}
#[tokio::test]
async fn separate_processes_spend_a_local_refresh_token_once() {
    let h = home();
    initial(&h);
    let vendor = Vendor::serve(vec![rotated()]).await;
    fs::write(h.path("fixture-socket"), vendor.addr.to_string()).unwrap();
    let mut children =
        ["left", "right"].map(|role| h.helper(role).stdin(Stdio::piped()).spawn().unwrap());
    timeout(Duration::from_secs(60), async {
        while !h.path("left.ready").exists() || !h.path("right.ready").exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    for child in &mut children {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"go\n")
            .await
            .unwrap();
    }
    for child in &mut children {
        assert!(
            timeout(LIMIT, child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
    assert_eq!(vendor.calls.lock().unwrap().len(), 1);
    assert_eq!(
        read(&h, ".codex/auth.json")["tokens"]["access_token"],
        "fresh"
    );
}

use super::*;
#[path = "network/grants.rs"]
mod grants;
#[cfg(unix)]
#[path = "network/review.rs"]
mod review;
use axum::{
    Router,
    http::{HeaderMap, StatusCode, Uri},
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
    task::JoinHandle,
    time::{sleep, timeout},
};
const LIMIT: Duration = Duration::from_secs(30);
type Call = (String, String, Option<String>);
struct Vendor {
    addr: SocketAddr,
    calls: Arc<Mutex<Vec<Call>>>,
    server: JoinHandle<std::io::Result<()>>,
}
impl Vendor {
    async fn serve(replies: Vec<(u16, Value)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let log = calls.clone();
        let replies = Arc::new(replies);
        let app =
            Router::new().fallback(post(move |uri: Uri, headers: HeaderMap, body: String| {
                let mut log = log.lock().unwrap();
                let i = log.len();
                let originator = headers
                    .get("originator")
                    .map(|v| v.to_str().unwrap().to_owned());
                log.push((uri.path().to_owned(), body, originator));
                let (status, body) = replies.get(i).cloned().unwrap_or((500, Value::Null));
                async move { (StatusCode::from_u16(status).unwrap(), body.to_string()) }
            }));
        let server = tokio::spawn(axum::serve(listener, app).into_future());
        Self {
            addr,
            calls,
            server,
        }
    }

    async fn stop(self) {
        self.server.abort();
        assert!(self.server.await.unwrap_err().is_cancelled());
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
#[tokio::test]
async fn permanent_refusals_follow_the_endpoint_code_and_current_generation() {
    for (status, body, gone) in [
        (
            401,
            json!({"error":{"code":"refresh_token_invalidated"}}),
            true,
        ),
        (400, json!({"error":{"code":"refresh_token_expired"}}), true),
        (400, json!({"error":"refresh_token_reused"}), true),
        (403, json!({"code":"REFRESH_TOKEN_INVALIDATED"}), true),
        (400, json!({"error":"invalid_grant"}), true),
        (401, json!({"error":"unauthorized_client"}), true),
        (401, json!("proxy response"), false),
        (401, Value::Null, false),
        (400, json!({"error":"invalid_request"}), false),
        (403, json!({"error":"invalid_grant"}), false),
        (500, json!({"error":"server_error"}), false),
        (502, json!("upstream error"), false),
        (429, json!({"error":{"code":"rate_limit_exceeded"}}), false),
    ] {
        let h = home();
        initial(&h);
        let vendor = Vendor::serve(vec![(status, body)]).await;
        let (adapter, rt) = host(h.home(), vendor.addr, vendor.addr.port());
        let renew = adapter.renewals(rt);
        let result = renew
            .renew_for(key("one"), previous(), Reason::Unauthorized)
            .await;
        assert_eq!(
            result.err(),
            Some(if gone { Error::Refused } else { Error::Network })
        );
        renew.shutdown().await;
        assert_eq!(h.path("codex-signin-gone.json").exists(), gone);
        let db = library(&h);
        let local = local(&h);
        let current = || local.checkout(&db, &key("one"), Timestamp::UNIX_EPOCH);
        assert_eq!(current().is_err(), gone);
        put(&h, ".codex", auth("ws-one", "newer"));
        assert_eq!(current().unwrap().auth.access().0, b"newer");
        let calls = vendor.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            serde_json::from_str::<Value>(&calls[0].1).unwrap()["refresh_reason"],
            "unauthorized_recovery"
        );
    }
}
#[tokio::test]
async fn saved_workspace_rotation_and_access_only_never_touch_the_primary() {
    let h = home();
    initial(&h);
    let rows = json!([{"agent":"codex","id":"one","user":"A","auth":auth("ws-one","first")},{"agent":"codex","id":"two","user":"B","auth":auth("ws-two","second"),"on":true},{"agent":"codex","id":"three","user":"C","auth":auth("ws-three","third"),"on":true,"accessOnly":true}]);
    fs::write(h.path("logins.json"), rows.to_string()).unwrap();
    let vendor = Vendor::serve(vec![rotated()]).await;
    let (adapter, rt) = host(h.home(), vendor.addr, vendor.addr.port());
    let renew = adapter.renewals(rt);
    let observed = |i: usize| {
        Auth::parse(rows[i]["auth"].to_string().as_bytes())
            .unwrap()
            .observed()
            .unwrap()
    };
    assert!(matches!(
        renew
            .renew_for(key("three"), observed(2), Reason::Forced)
            .await,
        Err(Error::Refused)
    ));
    assert!(matches!(
        renew.renew(key("two"), observed(0)).await,
        Err(Error::Conflict)
    ));
    assert!(vendor.calls.lock().unwrap().is_empty());
    let result = renew
        .renew_for(key("two"), observed(1), Reason::Forced)
        .await
        .unwrap();
    assert_eq!(result.access.0, b"fresh");
    renew.shutdown().await;
    let after = read(&h, "logins.json");
    assert_eq!(after[0], rows[0]);
    assert_eq!(after[2], rows[2]);
    assert_eq!(after[1]["auth"]["tokens"]["refresh_token"], "fresh-r");
    assert_eq!(read(&h, ".codex/auth.json"), rows[0]["auth"]);
    let calls = vendor.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    let body = serde_json::from_str::<Value>(&calls[0].1).unwrap();
    assert_eq!(body["refresh_reason"], "forced");
    assert_eq!(body["refresh_token"], "rotate-second");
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

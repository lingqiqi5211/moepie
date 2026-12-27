//! Private client tests. All addresses and credential locations are sandboxed.
use super::*;
use crate::{
    catalog::FetchError,
    fs_store::{Access, write_atomic},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{ClientBuilder, Method};
use serde_json::{Value, json};
use std::{
    future::poll_fn,
    sync::atomic::{AtomicI64, Ordering},
    task::Poll,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

struct Local;
impl Outbound for Local {
    fn client(&self, at: &Url, _: Option<&str>) -> Result<ClientBuilder, FetchError> {
        assert!(
            at.host_str() == Some("127.0.0.1")
                && at.port().is_some_and(|port| !matches!(port, 3425 | 3430))
        );
        Ok(ClientBuilder::new().no_proxy())
    }
}
#[tokio::test]
async fn grant_selects_its_own_route_after_inference_bypass() {
    #[derive(Default)]
    struct Routes(Mutex<Vec<String>>);
    impl Outbound for Routes {
        fn client(&self, _: &Url, _: Option<&str>) -> Result<ClientBuilder, FetchError> {
            Err(FetchError::Denied)
        }
        fn for_request<'a>(
            &'a self,
            at: &'a Url,
            proxy: Option<&'a str>,
        ) -> crate::catalog::ClientFuture<'a> {
            Box::pin(async move {
                assert!(proxy.is_none());
                self.0.lock().unwrap().push(at.path().into());
                if at.path() == "/token" {
                    return Err(FetchError::Denied);
                }
                Local.shared(at, proxy)
            })
        }
    }
    let mut r = Rig::new().await;
    let routes = Arc::new(Routes::default());
    r.client.http = routes.clone();
    let tail = "/endpoints/openapi/chat/completions";
    let req = Request::new(Method::POST, format!("{}{tail}", r.root).parse().unwrap());
    let result = r
        .client
        .send_at(
            &ProviderSettings::new("fixture"),
            req,
            Default::default(),
            InferenceEndpoint {
                vertex: &r.v,
                base: &r.root,
            },
        )
        .await;
    assert!(matches!(result, Err(VertexError::Network)));
    assert_eq!(*routes.0.lock().unwrap(), [tail, "/token"]);
}

struct TestTime(AtomicI64);
impl Clock for TestTime {
    fn now(&self) -> jiff::Timestamp {
        jiff::Timestamp::from_second(self.0.load(Ordering::SeqCst)).unwrap()
    }
}
const TIME: i64 = 1800000000;
struct Rig {
    dir: tempfile::TempDir,
    server: TcpListener,
    root: String,
    clock: Arc<TestTime>,
    client: VertexClient,
    v: Vertex,
}
fn user() -> Value {
    json!({"type":"authorized_user","refresh_token":"fake-refresh","client_id":"sample","client_secret":"secret-example"})
}
const TOKEN: &str = r#"{"access_token":"sample-access"}"#;
const IAM: &str = r#"{"accessToken":"sample-iam"}"#;
struct Call {
    head: String,
    body: String,
    conn: TcpStream,
}
impl Call {
    async fn reply(mut self, status: u16, body: &str) {
        let resp = format!(
            "HTTP/1.1 {status} Test\r\nLocation: /trap\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = self.conn.write_all(resp.as_bytes()).await;
    }
}
impl Rig {
    async fn new() -> Self {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", server.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let paths = CredentialPaths {
            home: Some(dir.path().into()),
            cloud_sdk: Some(dir.path().into()),
            ..Default::default()
        };
        let clock = Arc::new(TestTime(AtomicI64::new(TIME)));
        let mut client = VertexClient::new(Arc::new(Local), paths)
            .with_clock(clock.clone())
            .with_timeout(Duration::from_secs(5));
        client.oauth = format!("{root}/token");
        client.iam = format!("{root}/iam");
        let v = Vertex {
            project: "demo-42".into(),
            location: "global".into(),
            ..Default::default()
        };
        let r = Self {
            dir,
            server,
            root,
            clock,
            client,
            v,
        };
        r.save(user());
        r
    }
    fn save(&self, v: Value) {
        write_atomic(
            &self.dir.path().join("application_default_credentials.json"),
            v.to_string().as_bytes(),
            Access::Private,
        )
        .unwrap();
    }
    async fn next(&self) -> Call {
        timeout(Duration::from_secs(8), async {
            let (mut conn, _) = self.server.accept().await.unwrap();
            let mut data = vec![];
            loop {
                let n = conn.read_buf(&mut data).await.unwrap();
                assert!(n > 0 && data.len() < 65536);
                if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&data[..pos]).to_lowercase();
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: "))
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0usize);
                    if data.len() >= pos + 4 + len {
                        return Call {
                            head,
                            body: String::from_utf8(data[pos + 4..].to_vec()).unwrap(),
                            conn,
                        };
                    }
                }
            }
        })
        .await
        .expect("missing request")
    }
    async fn token(&self) -> ResultToken {
        self.client.access(&self.v, None).await
    }
    async fn answer(&self, status: u16, body: &str) -> ResultToken {
        tokio::join!(self.token(), async {
            self.next().await.reply(status, body).await
        })
        .0
    }
}
fn check(result: ResultToken, want: &str) {
    let token = result.unwrap();
    assert!(token.value == want);
    assert!(token.value.is_sensitive());
    assert!(!format!("{:?}", token.value).contains(want));
}
#[test]
fn paths_never_fall_through_to_another_identity() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut paths = CredentialPaths {
        home: Some(home.into()),
        app_data: Some(home.into()),
        google_credentials: Some("~/env".into()),
        cloud_sdk: Some("~/sdk".into()),
    };
    assert_eq!(
        paths.resolve("~/given").unwrap(),
        (home.join("given"), Source::Provider)
    );
    assert_eq!(
        paths.resolve("").unwrap(),
        (home.join("env"), Source::Environment)
    );
    paths.google_credentials = Some("relative".into());
    assert_eq!(paths.resolve(""), Err(VertexError::Path));
    paths.google_credentials = None;
    assert_eq!(
        paths.resolve("").unwrap().0,
        home.join("sdk/application_default_credentials.json")
    );
    paths.cloud_sdk = None;
    let gcloud = if cfg!(windows) {
        home.join("gcloud")
    } else {
        home.join(".config/gcloud")
    };
    assert_eq!(
        paths.resolve("").unwrap().0,
        gcloud.join("application_default_credentials.json")
    );
    assert!(
        paths
            .advice(&gcloud.join("legacy_credentials/identity/adc.json"), false)
            .contains("auth login")
    );
    assert!(
        paths
            .advice(&gcloud.join("application_default_credentials.json"), true)
            .contains("--impersonate-service-account")
    );
    assert!(paths.advice(&home.join("copy"), false).contains("replace"));
}
#[tokio::test]
async fn user_grant_reuses_undated_tokens_and_renews_before_expiry_or_on_file_change() {
    let r = Rig::new().await;
    let (t, _) = tokio::join!(r.token(), async {
        let req = r.next().await;
        assert!(
            req.head.starts_with("post /token ")
                && req.head.contains("application/x-www-form-urlencoded")
        );
        let form = url::form_urlencoded::parse(req.body.as_bytes()).collect::<HashMap<_, _>>();
        assert!(
            form.len() == 4
                && form["refresh_token"] == "fake-refresh"
                && form["grant_type"] == "refresh_token"
                && form["client_id"] == "sample"
                && form["client_secret"] == "secret-example"
        );
        req.reply(200, TOKEN).await;
    });
    check(t, "Bearer sample-access");
    r.clock.0.store(TIME + 3299, Ordering::SeqCst);
    check(r.token().await, "Bearer sample-access");
    r.clock.0.store(TIME + 3300, Ordering::SeqCst);
    check(
        r.answer(200, r#"{"access_token":"next","expires_in":7200}"#)
            .await,
        "Bearer next",
    );
    let mut changed = user();
    changed["refresh_token"] = json!("changed-sample");
    r.save(changed);
    check(r.answer(200, TOKEN).await, "Bearer sample-access");
}
#[tokio::test]
async fn rsa_assertions_verify_with_both_pem_encodings() {
    let r = Rig::new().await;
    for (i, pem) in [
        include_str!("../fixtures/vertex/sample.pem"),
        include_str!("../fixtures/vertex/sample-rsa.pem"),
    ]
    .iter()
    .enumerate()
    {
        r.save(json!({"type":"service_account","client_email":"sample@example.invalid","private_key":pem,"private_key_id":if i==0{"key-id"}else{""}}));
        let (t, _) = tokio::join!(r.token(), async {
            let req = r.next().await;
            let form = url::form_urlencoded::parse(req.body.as_bytes()).collect::<HashMap<_, _>>();
            assert!(
                form.len() == 2
                    && form["grant_type"] == "urn:ietf:params:oauth:grant-type:jwt-bearer"
            );
            let (msg, sig) = form["assertion"].rsplit_once('.').unwrap();
            let key = ring::signature::UnparsedPublicKey::new(
                &ring::signature::RSA_PKCS1_2048_8192_SHA256,
                include_bytes!("../fixtures/vertex/public.der"),
            );
            key.verify(msg.as_bytes(), &URL_SAFE_NO_PAD.decode(sig).unwrap())
                .unwrap();
            let (h, c) = msg.split_once('.').unwrap();
            let decode = |s: &str| {
                serde_json::from_slice::<Value>(&URL_SAFE_NO_PAD.decode(s).unwrap()).unwrap()
            };
            let h = decode(h);
            assert!(h["alg"] == "RS256" && h["typ"] == "JWT" && h.get("kid").is_some() == (i == 0));
            assert_eq!(
                decode(c),
                json!({"iss":"sample@example.invalid","scope":"https://www.googleapis.com/auth/cloud-platform","aud":r.client.oauth,"iat":TIME-10,"exp":TIME+3590})
            );
            req.reply(200, TOKEN).await;
        });
        check(t, "Bearer sample-access");
    }
}
#[tokio::test]
async fn iam_uses_fixed_host_delegates_and_source_identity() {
    for gcloud in [false, true] {
        let mut r = Rig::new().await;
        if gcloud {
            r.save(json!({"type":"impersonated_service_account","service_account_impersonation_url":"https://wrong.invalid/serviceAccounts/sample%40example.invalid:generateAccessToken","source_credentials":user(),"delegates":["one","projects/other/serviceAccounts/two"]}));
        } else {
            r.v.impersonate = "sample@example.invalid".into();
        }
        let (t, _) = tokio::join!(r.token(), async {
            r.next().await.reply(200, TOKEN).await;
            let req = r.next().await;
            assert!(req.head.starts_with("post /iam/projects/-/serviceaccounts/sample@example.invalid:generateaccesstoken ") && req.head.contains("authorization: bearer sample-access"));
            let mut want = json!({"scope":["https://www.googleapis.com/auth/cloud-platform"],"lifetime":"3600s"});
            if gcloud {
                want["delegates"] = json!([
                    "projects/-/serviceAccounts/one",
                    "projects/other/serviceAccounts/two"
                ]);
            }
            assert_eq!(serde_json::from_str::<Value>(&req.body).unwrap(), want);
            req.reply(200, IAM).await;
        });
        check(t, "Bearer sample-iam");
        check(r.token().await, "Bearer sample-iam");
    }
}
#[tokio::test]
async fn refusals_are_sanitized_and_retriable_failures_do_not_request_login() {
    let r = Rig::new().await;
    for code in [400, 401, 408, 429, 500, 503, 307] {
        let err = r
            .answer(
                code,
                r#"{"error_description":"fake-refresh sample-access"}"#,
            )
            .await
            .err()
            .unwrap();
        assert_eq!(
            matches!(err, VertexError::SignIn(_, _)),
            matches!(code, 400 | 401)
        );
        assert!(!format!("{err} {err:?}").contains("fake-refresh"));
        if code == 307 {
            assert_eq!(err, VertexError::Status(307));
        }
    }
    for body in ["{}", "{", r#"{"access_token":""}"#] {
        assert!(matches!(
            r.answer(200, body).await,
            Err(VertexError::Response)
        ));
    }
    check(r.answer(200, TOKEN).await, "Bearer sample-access");
}
#[tokio::test]
async fn rejected_files_never_reach_google_or_leak_private_values() {
    let mut r = Rig::new().await;
    for c in [
        json!({"type":"external_account"}),
        json!({"type":"authorized_user","refresh_token":"fake-refresh"}),
        json!({"type":"service_account","client_email":"sample@example.invalid","private_key":"fake-refresh"}),
        json!({"type":"impersonated_service_account","service_account_impersonation_url":"wrong"}),
        json!({"type":"authorized_user","universe_domain":"other.invalid"}),
    ] {
        r.save(c);
        let err = r.token().await.err().unwrap();
        assert!(matches!(err, VertexError::Credentials(_)));
        assert!(!format!("{err} {err:?}").contains("fake-refresh"));
    }
    r.client.paths.google_credentials = Some(r.dir.path().join("missing"));
    assert!(matches!(
        r.token().await,
        Err(VertexError::File(Source::Environment))
    ));
    r.v.credentials = "~/absent".into();
    assert!(matches!(
        r.token().await,
        Err(VertexError::File(Source::Provider))
    ));
}

async fn pending<F: Future>(mut f: std::pin::Pin<&mut F>) {
    poll_fn(|cx| {
        assert!(f.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
}
#[tokio::test]
async fn concurrent_requests_share_both_a_failure_and_a_success() {
    let r = Rig::new().await;
    for status in [503, 200] {
        let mut a = Box::pin(r.token());
        let mut b = Box::pin(r.token());
        let mut c = Box::pin(r.token());
        pending(a.as_mut()).await;
        pending(b.as_mut()).await;
        pending(c.as_mut()).await;
        let (a, b, c, _) =
            tokio::join!(a, b, c, async { r.next().await.reply(status, TOKEN).await });
        if status == 503 {
            for t in [a, b, c] {
                assert!(matches!(t, Err(VertexError::Status(503))));
            }
        } else {
            let first = a.unwrap();
            assert!(Arc::ptr_eq(&first, &b.unwrap()) && Arc::ptr_eq(&first, &c.unwrap()));
        }
    }
}
#[tokio::test]
async fn cancelled_leader_and_waiter_never_poison_the_next_exchange() {
    let r = Rig::new().await;
    let mut first = Box::pin(r.token());
    let call = tokio::select! {_=&mut first=>panic!("unexpected exchange"),req=r.next()=>req};
    let mut waiter = Box::pin(r.token());
    pending(waiter.as_mut()).await;
    let mut survivor = Box::pin(r.token());
    pending(survivor.as_mut()).await;
    drop(waiter);
    drop(first);
    drop(call);
    let (t, _) = tokio::join!(survivor, async { r.next().await.reply(200, TOKEN).await });
    check(t, "Bearer sample-access");
}
#[tokio::test]
async fn hung_grants_have_a_deadline_and_can_retry() {
    let r = Rig::new().await;
    let mut f = Box::pin(r.token());
    let call = tokio::select! {_=&mut f=>panic!("unexpected exchange"),req=r.next()=>req};
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(6)).await;
    assert!(matches!(f.await, Err(VertexError::Timeout)));
    tokio::time::resume();
    drop(call);
    check(r.answer(200, TOKEN).await, "Bearer sample-access");
}
#[tokio::test]
async fn optional_nulls_in_credentials_allow_a_user_grant() {
    let r = Rig::new().await;
    let mut c = user();
    for field in [
        "private_key_id",
        "universe_domain",
        "client_secret",
        "private_key",
        "client_email",
        "service_account_impersonation_url",
    ] {
        c[field] = Value::Null;
    }
    r.save(c);
    check(r.answer(200, TOKEN).await, "Bearer sample-access");
}
#[tokio::test]
async fn clock_rollback_renews_the_grant() {
    let r = Rig::new().await;
    check(r.answer(200, TOKEN).await, "Bearer sample-access");
    r.clock.0.store(TIME - 1, Ordering::SeqCst);
    check(
        r.answer(200, r#"{"access_token":"again"}"#).await,
        "Bearer again",
    );
}
#[tokio::test]
async fn timestamp_alone_invalidates_and_failed_rotation_never_reuses_the_token() {
    let r = Rig::new().await;
    check(r.answer(200, TOKEN).await, "Bearer sample-access");
    let file = std::fs::File::options()
        .write(true)
        .open(r.dir.path().join("application_default_credentials.json"))
        .unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000))
        .unwrap();
    drop(file);
    check(
        r.answer(200, r#"{"access_token":"fresh"}"#).await,
        "Bearer fresh",
    );
    let mut c = user();
    c["refresh_token"] = json!("changed-sample");
    r.save(c);
    assert!(matches!(
        r.answer(503, "{}").await,
        Err(VertexError::Status(503))
    ));
}
#[tokio::test]
async fn foreign_universe_oversized_oauth_and_iam_forbidden_are_distinct() {
    let mut r = Rig::new().await;
    let mut c = user();
    c["universe_domain"] = json!("foreign.invalid");
    r.save(c);
    assert!(matches!(
        r.token().await,
        Err(VertexError::Credentials("expected googleapis.com"))
    ));
    r.save(user());
    let oversized = format!("{TOKEN}{}", " ".repeat((1 << 20) + 1 - TOKEN.len()));
    assert!(matches!(
        r.answer(200, &oversized).await,
        Err(VertexError::Response)
    ));
    r.v.impersonate = "sample@example.invalid".into();
    let (res, ()) = tokio::join!(r.token(), async {
        r.next().await.reply(200, TOKEN).await;
        r.next().await.reply(403, "{}").await;
    });
    assert!(
        res.err()
            .unwrap()
            .to_string()
            .contains("roles/iam.serviceAccountTokenCreator")
    );
}
#[tokio::test]
async fn wrong_destinations_are_rejected_before_mint_and_redirects_stop() {
    let r = Rig::new().await;
    let mut p = ProviderSettings::from_preset("google-vertex", None).unwrap();
    p.discovery.insert(
        "vertex".into(),
        serde_json::value::to_raw_value(&r.v).unwrap(),
    );
    let base = r.v.base().unwrap();
    let tail = "/publishers/google/models/gemini-demo:generateContent";
    for bad in [
        base.replace("demo-42", "demo-420"),
        base.replace("global", "global-x"),
        base.replace("global", "eu"),
        base.replace(".com/", ".com.invalid/"),
        base.replace("https:", "http:"),
        base.replace(".com/", ".com:8443/"),
        base.replace("https://", "https://other@"),
        r.root.clone(),
    ] {
        let req = Request::new(Method::POST, format!("{bad}{tail}").parse().unwrap());
        assert!(matches!(
            r.client.send(&p, req, Default::default()).await,
            Err(VertexError::Address)
        ));
    }
    assert!(allowed(
        &r.v.probe("gemini-demo").unwrap().url().clone(),
        &base
    ));
    for id in ["bad/model", "bad%2Fmodel", "bad%2fmodel"] {
        let at = format!("{base}/publishers/google/models/{id}:generateContent");
        assert!(!allowed(&at.parse().unwrap(), &base));
    }
    let root = format!("{}/v1/projects/demo-42/locations/global", r.root);
    let mut req = Request::new(Method::POST, format!("{root}{tail}").parse().unwrap());
    req.headers_mut()
        .insert("x-api-key", HeaderValue::from_static("wrong"));
    req.headers_mut()
        .insert("anthropic-beta", HeaderValue::from_static("client-flag"));
    p.headers
        .insert("Anthropic-Beta".into(), "vendor-flag".into());
    for name in [
        "x-goog-user-project",
        "host",
        "Authorization",
        "x-goog-api-key",
        "x-forwarded-host",
    ] {
        p.headers.insert(name.into(), "wrong".into());
    }
    p.headers
        .insert("X-Vertex-AI-LLM-Request-Type".into(), "shared".into());
    let (res, _) = tokio::join!(
        timeout(
            Duration::from_secs(5),
            r.client.send_at(
                &p,
                req,
                Default::default(),
                InferenceEndpoint {
                    vertex: &r.v,
                    base: &root
                }
            )
        ),
        async {
            r.next().await.reply(200, TOKEN).await;
            let call = r.next().await;
            assert!(
                call.head.contains("authorization: bearer sample-access")
                    && call.head.contains("x-vertex-ai-llm-request-type: shared")
                    && call.head.contains("anthropic-beta: client-flag")
                    && call.head.contains("anthropic-beta: vendor-flag")
                    && !call.head.contains("wrong")
            );
            call.reply(307, "{}").await;
        }
    );
    assert_eq!(res.unwrap().unwrap().status(), 307);
}

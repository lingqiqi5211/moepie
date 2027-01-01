//! Use real sockets for request headers and origin isolation. The scripted
//! transport also lets us control time and inspect the per-hop client policy.
use super::{LIST, Local, Metadata, NOW, ProviderSettings};
use axum::{
    Router,
    http::{HeaderMap, StatusCode, Uri, header},
    response::IntoResponse,
};
use moepie_core::{
    catalog::{FetchError, Fetcher, LiveCache, Outbound},
    providers::ProviderTls,
};
use moepie_unit_tests::TestSandbox;
use reqwest::{ClientBuilder, Request, Response, Url};
use std::{
    collections::VecDeque,
    fs,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle};

const BASE: &str = "https://vendor.invalid/v1";
const MORE: &str = r#"{"data":[{"id":"first"}],"has_more":true,"last_id":"a/b"}"#;

fn vendor(base: &str) -> ProviderSettings {
    let mut p = ProviderSettings::new("fixture");
    p.endpoints.chat = Some(base.into());
    p
}

struct Wire {
    base: String,
    hits: Arc<Mutex<Vec<(Uri, HeaderMap)>>>,
    task: JoinHandle<()>,
}

impl Wire {
    async fn start(replies: Vec<axum::response::Response>) -> Self {
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        assert!(!matches!(address.port(), 3425 | 3430));
        let hits = Arc::new(Mutex::new(Vec::new()));
        let seen = hits.clone();
        let queue = Arc::new(Mutex::new(VecDeque::from(replies)));
        let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
            seen.lock().unwrap().push((uri, headers));
            let reply = queue.lock().unwrap().pop_front();
            async move { reply.unwrap_or_else(|| StatusCode::BAD_REQUEST.into_response()) }
        });
        let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        Self {
            base: format!("http://{address}/v1"),
            hits,
            task,
        }
    }
    async fn finish(self) -> Vec<(Uri, HeaderMap)> {
        self.task.abort();
        let _ = self.task.await;
        std::mem::take(&mut *self.hits.lock().unwrap())
    }
}

#[tokio::test]
async fn auth_choices_each_restart_at_the_page_and_keep_headers_on_the_wire() {
    let redirect = || {
        (
            StatusCode::TEMPORARY_REDIRECT,
            [(header::LOCATION, "alias?here=1#unused")],
        )
            .into_response()
    };
    let wire = Wire::start(vec![
        redirect(),
        (
            StatusCode::UNAUTHORIZED,
            "authorization and x-api-key cannot both be present",
        )
            .into_response(),
        redirect(),
        StatusCode::FORBIDDEN.into_response(),
        redirect(),
        MORE.into_response(),
        redirect(),
        LIST.into_response(),
    ])
    .await;
    let mut p = ProviderSettings::new("fixture");
    p.endpoints.anthropic = Some(wire.base.clone());
    p.discovery.insert(
        "modelsURL".into(),
        serde_json::value::to_raw_value(&format!("{}/models?keep=1", wire.base)).unwrap(),
    );
    p.add_key("fixture-token", None).unwrap();
    p.headers.insert("x-extra".into(), "one".into());
    let result = Fetcher::new(&Local)
        .fetch(&p, &Metadata::default(), None, NOW)
        .await;
    let hits = wire.finish().await;
    assert_eq!(hits.len(), 8);
    let result = result.unwrap();
    assert_eq!(result.learned_auth.as_deref(), Some("bearer"));
    assert_eq!(
        result
            .live
            .models
            .iter()
            .map(|m| &*m.id)
            .collect::<Vec<_>>(),
        ["first", "a"]
    );
    for (index, (uri, headers)) in hits.iter().enumerate() {
        let expected = match index {
            6 => "/v1/models?keep=1&after_id=a%2Fb&limit=1000",
            0 | 2 | 4 => "/v1/models?keep=1",
            _ => "/v1/alias?here=1",
        };
        assert_eq!(uri.to_string(), expected);
        assert_eq!(
            headers.get("authorization").map(|v| v.as_bytes()),
            (index / 2 != 1).then_some(&b"Bearer fixture-token"[..])
        );
        assert_eq!(
            headers.get("x-api-key").map(|v| v.as_bytes()),
            (index < 4).then_some(&b"fixture-token"[..])
        );
        assert_eq!(headers["x-extra"], "one");
        assert_eq!(headers["anthropic-version"], "2023-06-01");
        assert!(!headers.contains_key(header::REFERER));
    }
}

#[tokio::test]
async fn a_later_cross_origin_hop_never_connects_or_changes_the_cache() {
    let trap = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = trap.local_addr().unwrap();
    assert!(!matches!(address.port(), 3425 | 3430));
    let target = format!("http://{address}/other?fixture-marker");
    let wire = Wire::start(vec![
        LIST.into_response(),
        (
            StatusCode::TEMPORARY_REDIRECT,
            [(header::LOCATION, "/moved")],
        )
            .into_response(),
        (StatusCode::FOUND, [(header::LOCATION, target)]).into_response(),
    ])
    .await;
    let mut p = vendor(&wire.base);
    p.add_key("fixture-token", None).unwrap();
    let home = TestSandbox::new();
    let cache = LiveCache::new(&home.path("db"), &p.id);
    let fetcher = Fetcher::new(&Local);
    let db = Metadata::default();
    cache.refresh(&fetcher, &p, &db, NOW).await.unwrap();
    let saved = fs::read(cache.path()).unwrap();
    let result = tokio::select! {
        r = cache.refresh(&fetcher, &p, &db, jiff::Timestamp::from_second(1).unwrap()) => Some(r.err()),
        _ = trap.accept() => None,
    };
    let hits = wire.finish().await;
    assert!(result.is_some(), "unexpected connection to another port");
    assert!(
        tokio::time::timeout(Duration::from_millis(30), trap.accept())
            .await
            .is_err()
    );
    let error = result.unwrap().unwrap();
    assert_eq!(error, FetchError::Status(302));
    assert_eq!(hits.len(), 3);
    assert!(!format!("{error} {error:?}").contains("fixture-marker"));
    assert_eq!(fs::read(cache.path()).unwrap(), saved);
}

type Exchange = (Url, Option<String>, bool);

struct Script {
    replies: Mutex<VecDeque<Response>>,
    calls: Mutex<Vec<Exchange>>,
    latency: Duration,
}
impl Script {
    fn new(replies: impl IntoIterator<Item = Response>) -> Self {
        Self {
            replies: Mutex::new(replies.into_iter().collect()),
            calls: Mutex::default(),
            latency: Duration::ZERO,
        }
    }
    async fn get(&self, p: &ProviderSettings) -> Result<Vec<String>, FetchError> {
        Fetcher::new(self)
            .fetch(p, &Metadata::default(), None, NOW)
            .await
            .map(|out| out.live.models.into_iter().map(|m| m.id).collect())
    }
}
impl Outbound for Script {
    fn allows_list_redirects(&self) -> bool {
        true
    }

    fn client(&self, _: &Url, _: Option<&str>) -> Result<ClientBuilder, FetchError> {
        Err(FetchError::Denied)
    }
    fn execute_for<'a>(
        &'a self,
        request: Request,
        proxy: Option<&'a str>,
        tls: ProviderTls<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<Response, FetchError>> + Send + 'a>> {
        Box::pin(async move {
            assert_eq!(request.method(), reqwest::Method::GET);
            let url = request.url();
            self.calls.lock().unwrap().push((
                url.clone(),
                proxy.map(str::to_owned),
                tls.skips_verification(url),
            ));
            if !self.latency.is_zero() {
                tokio::time::sleep(self.latency).await;
            }
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .ok_or(FetchError::Denied)
        })
    }
}
fn response(code: u16, location: Option<&str>, body: impl Into<reqwest::Body>) -> Response {
    let mut reply = axum::http::Response::builder().status(code);
    if let Some(location) = location {
        reply = reply.header(header::LOCATION, location);
    }
    reply.body(body.into()).unwrap().into()
}
fn hop(code: u16, to: &str) -> Response {
    response(code, Some(to), "")
}
fn page(body: &'static str) -> Response {
    response(200, None, body)
}

#[tokio::test]
async fn nine_hops_resolve_relative_to_each_response_and_recheck_policy() {
    let s = Script::new([
        hop(301, "https://VENDOR.invalid:443/alias/one"),
        hop(302, "two#discard"),
        hop(303, "../top"),
        hop(307, "?start"),
        hop(308, "/four"),
        hop(301, "five"),
        hop(302, "six"),
        hop(307, "seven"),
        hop(308, "eight"),
        page(LIST),
    ]);
    let mut p = vendor(BASE);
    p.proxy = Some("direct".into());
    p.transport.insert(
        "insecureTLS".into(),
        serde_json::value::to_raw_value(&true).unwrap(),
    );
    assert_eq!(s.get(&p).await, Ok(vec!["a".into()]));
    let calls = s.calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .map(|(url, _, _)| &url[url::Position::BeforePath..])
            .collect::<Vec<_>>(),
        [
            "/v1/models",
            "/alias/one",
            "/alias/two",
            "/top",
            "/top?start",
            "/four",
            "/five",
            "/six",
            "/seven",
            "/eight"
        ]
    );
    assert!(
        calls
            .iter()
            .all(|(_, proxy, tls)| proxy.as_deref() == Some("direct") && *tls)
    );
}

#[tokio::test]
async fn the_tenth_redirect_returns_its_own_status() {
    let s = Script::new(
        (0..9)
            .map(|_| hop(301, "/loop"))
            .chain([hop(308, "/stop"), page(LIST)]),
    );
    assert_eq!(s.get(&vendor(BASE)).await, Err(FetchError::Status(308)));
    assert_eq!(s.calls.lock().unwrap().len(), 10);
}

#[tokio::test]
async fn invalid_or_untrusted_locations_stop_before_another_exchange() {
    for (code, location) in [
        (307, Some("https://fixture@vendor.invalid/list")),
        (302, Some("https://:fixture@vendor.invalid/list")),
        (303, Some("https://vendor.invalid:8443/list")),
        (301, Some("//other.invalid/")),
        (308, Some("http://vendor.invalid/list")),
        (302, Some("https://[")),
        (301, None),
        (307, Some("")),
        (304, Some("/other")),
    ] {
        let s = Script::new([response(code, location, ""), page(LIST)]);
        assert_eq!(s.get(&vendor(BASE)).await, Err(FetchError::Status(code)));
        assert_eq!(s.calls.lock().unwrap().len(), 1);
    }
    let s = Script::new([hop(301, BASE), page(LIST)]);
    assert_eq!(
        s.get(&vendor("http://vendor.invalid:80/v1")).await,
        Err(FetchError::Status(301))
    );
    assert_eq!(s.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn only_the_final_response_uses_the_body_limit() {
    let large = || vec![b'!'; (8 << 20) + 1];
    let s = Script::new([response(303, Some("/moved"), large()), page(LIST)]);
    assert_eq!(s.get(&vendor(BASE)).await, Ok(vec!["a".into()]));
    let s = Script::new([hop(303, "/moved"), response(200, None, large())]);
    assert_eq!(s.get(&vendor(BASE)).await, Err(FetchError::TooLarge));
}

#[tokio::test]
async fn a_lost_cursor_cannot_repeat_or_publish_the_first_page() {
    for gemini in [false, true] {
        let mut p = ProviderSettings::new("fixture");
        let (data, query) = if gemini {
            p.endpoints.gemini = Some(BASE.into());
            (
                r#"{"models":[{"name":"models/a"}],"nextPageToken":"a/b"}"#,
                "pageSize=1000&pageToken=a%2Fb",
            )
        } else {
            p.endpoints.chat = Some(BASE.into());
            (MORE, "after_id=a%2Fb&limit=1000")
        };
        let s = Script::new([
            hop(302, "/first"),
            page(data),
            hop(302, "/first"),
            page(data),
        ]);
        assert_eq!(s.get(&p).await, Err(FetchError::Pagination));
        let calls = s.calls.lock().unwrap();
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[2].0.path(), "/v1/models");
        assert_eq!(calls[2].0.query(), Some(query));
    }
}

#[tokio::test(start_paused = true)]
async fn hops_share_the_absolute_list_deadline() {
    let mut s = Script::new([hop(302, "/second"), page(LIST)]);
    s.latency = Duration::from_secs(5);
    assert_eq!(s.get(&vendor(BASE)).await, Err(FetchError::Timeout));
    assert_eq!(s.calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn peer_lists_do_not_follow_even_a_relative_location() {
    let mut p = vendor(BASE);
    p.preset = Some("remote-magpie".into());
    p.add_key("fixture-peer", None).unwrap();
    let s = Script::new([hop(307, "/other"), page(LIST)]);
    assert_eq!(s.get(&p).await, Err(FetchError::Status(307)));
    assert_eq!(s.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn public_supplements_cannot_follow_a_relative_location() {
    let s = Script::new([page(LIST), hop(302, "/other"), page(LIST)]);
    assert_eq!(
        s.get(&vendor("https://aihubmix.com/v1")).await,
        Ok(vec!["a".into()])
    );
    let calls = s.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].0.path(), "/api/v1/models");
}

#[tokio::test]
async fn local_capabilities_and_metadata_are_single_exchange_downloads() {
    let mut p = vendor(BASE);
    p.preset = Some("ollama".into());
    p.decide = Some(BASE.into());
    let s = Script::new([page(LIST), hop(302, "/alias"), page(LIST)]);
    let result = Fetcher::new(&s)
        .fetch(&p, &Metadata::default(), None, NOW)
        .await
        .unwrap();
    assert_eq!(result.failures, [FetchError::Status(302)]);
    {
        let calls = s.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].0.path(), "/api/tags");
    }
    let s = Script::new([hop(307, "/alias"), page(LIST)]);
    let home = TestSandbox::new();
    let cache = moepie_core::catalog::MetadataCache::new(&home.path("metadata"));
    let err = cache
        .refresh(&Fetcher::new(&s), "https://vendor.invalid/api.json", NOW)
        .await
        .err();
    assert_eq!(err, Some(FetchError::Status(307)));
    assert_eq!(s.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_transport_must_opt_in_to_following_vendor_list_redirects() {
    struct DefaultPolicy;
    impl Outbound for DefaultPolicy {
        fn client(&self, url: &Url, proxy: Option<&str>) -> Result<ClientBuilder, FetchError> {
            Local.client(url, proxy)
        }
    }
    let wire = Wire::start(vec![
        (
            StatusCode::TEMPORARY_REDIRECT,
            [(header::LOCATION, "/alias")],
        )
            .into_response(),
        LIST.into_response(),
    ])
    .await;
    let result = Fetcher::new(&DefaultPolicy)
        .fetch(&vendor(&wire.base), &Metadata::default(), None, NOW)
        .await;
    let hits = wire.finish().await;
    assert_eq!(result.err(), Some(FetchError::Status(307)));
    assert_eq!(hits.len(), 1);
}

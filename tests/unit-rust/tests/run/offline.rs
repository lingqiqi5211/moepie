use super::*;
use futures_util::future::BoxFuture;
use moepie_gateway::{
    live::{Network, NetworkError},
    trace::Failure,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::time::Instant;

// All connections, including probes of the reserved test names, end here.
#[derive(Default)]
struct Link {
    up: bool,
    reaches: bool,
    checks: AtomicUsize,
    probes: Mutex<Vec<(String, u16)>>,
    replies: Mutex<VecDeque<Result<Step, NetworkError>>>,
}
impl Network for Link {
    fn has_interface(&self) -> BoxFuture<'_, bool> {
        self.checks.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { self.up })
    }
    fn reaches<'a>(&'a self, host: &'a str, port: u16) -> BoxFuture<'a, bool> {
        self.probes.lock().unwrap().push((host.into(), port));
        Box::pin(async { self.reaches })
    }
    fn retire(&self, _: &reqwest::Url, _: Option<&str>) {}
    fn send_until<'a>(
        &'a self,
        _: reqwest::Request,
        _: Option<&'a str>,
        _: Instant,
    ) -> BoxFuture<'a, Result<reqwest::Response, NetworkError>> {
        Box::pin(async {
            let (status, body) = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Err(NetworkError::Connect))?;
            Ok(axum::http::Response::builder()
                .status(status)
                .header("content-type", "application/json")
                .body(reqwest::Body::from(body))
                .unwrap()
                .into())
        })
    }
}
async fn rig(link: &Arc<Link>, edit: impl FnOnce(&mut [ProviderSettings])) -> Rig {
    Rig::with_network(
        &[],
        |p| {
            p[0].keys.truncate(1);
            p[0].endpoints.chat = Some("https://own.invalid/v1".into());
            p[1].endpoints.chat = Some("https://other.invalid/v1".into());
            p[1].endpoints.responses = p[0].endpoints.chat.clone();
            p[1].endpoints.anthropic = Some("https://192.168.11.12".into());
            p[1].endpoints.gemini = Some("https://other.invalid:443".into());
            edit(p);
        },
        false,
        |_| {},
        Some(link.clone()),
    )
    .await
}
#[tokio::test]
async fn offline_rests_nobody_and_rechecks_after_five_seconds() {
    let link = Arc::new(Link {
        up: true,
        ..Default::default()
    });
    let r = rig(&link, |_| {}).await;
    let _clock = frozen();
    for seconds in [0, 4, 1] {
        if seconds > 0 {
            tokio::time::advance(Duration::from_secs(seconds)).await;
        }
        let reply = r.post(CHAT, request("group/keep")).await;
        assert_eq!(reply.status(), 502);
        let route = cases::route(&r);
        assert_eq!(route.tries.len(), 2, "{seconds} {route:?}");
        for t in route.tries {
            assert_eq!(t.result.fail, Some(Failure::Offline));
            assert!(!t.result.rested);
        }
        assert!(!r.resting(0));
        assert_eq!(
            link.checks.load(Ordering::Relaxed),
            if seconds == 1 { 2 } else { 1 }
        );
    }
    assert_eq!(
        *link.probes.lock().unwrap(),
        vec![(String::from("other.invalid"), 443); 2]
    );
}
#[tokio::test]
async fn no_interface_still_fails_over_but_an_answer_suppresses_probes() {
    let link = Arc::new(Link::default());
    link.replies
        .lock()
        .unwrap()
        .extend([Err(NetworkError::Connect), Ok(OK)]);
    let r = rig(&link, |_| {}).await;
    assert_eq!(r.post(CHAT, request("group/team")).await.status(), 200);
    assert_eq!(
        cases::route(&r).tries[0].result.fail,
        Some(Failure::Offline)
    );
    assert!(link.probes.lock().unwrap().is_empty());
    assert!(!r.resting(0));
    // A second lane keeps the last-lane retries from straddling the 15 s boundary.
    let _clock = frozen();
    tokio::time::advance(Duration::from_secs(14)).await;
    link.replies
        .lock()
        .unwrap()
        .extend([Err(NetworkError::Connect), Ok(OK)]);
    assert_eq!(r.post(CHAT, request("group/team")).await.status(), 200);
    assert_eq!(cases::route(&r).tries.len(), 2);
    assert!(r.resting(0));
    assert_eq!(link.checks.load(Ordering::Relaxed), 1);
}
#[tokio::test]
async fn reachable_peer_or_no_eligible_peer_does_not_excuse_a_failure() {
    for proxy in [false, true] {
        let link = Arc::new(Link {
            up: true,
            reaches: !proxy,
            ..Default::default()
        });
        let r = rig(&link, |p| {
            if proxy {
                p[1].proxy = Some("http://proxy.invalid".into());
            }
        })
        .await;
        link.replies
            .lock()
            .unwrap()
            .extend([Err(NetworkError::Connect), Ok(OK)]);
        assert_eq!(r.post(CHAT, request("group/team")).await.status(), 200);
        assert_eq!(cases::route(&r).tries.len(), 2);
        assert!(r.resting(0));
        assert_eq!(link.probes.lock().unwrap().len(), usize::from(!proxy));
    }
}
#[tokio::test]
async fn codex_relay_and_models_failures_do_not_bias_the_next_conversation() {
    for path in ["misc/status", "models?client_version=1"] {
        for failure in [
            Err(NetworkError::Connect),
            Err(NetworkError::Proxy),
            Ok((502, "relay unavailable")),
        ] {
            let link = Arc::new(Link::default());
            link.replies
                .lock()
                .unwrap()
                .extend([failure, Err(NetworkError::Connect), Ok(OK)]);
            let r = rig(&link, |_| {}).await;
            let response = r
                .client
                .get(format!("{}/backend-api/codex/{path}", r.url))
                .bearer_auth("fake-client")
                .send()
                .await
                .unwrap();
            if path.starts_with("models") {
                assert!(response.text().await.unwrap().contains("a/m"));
            } else {
                assert_eq!(response.status(), 502);
            }
            assert_eq!(link.replies.lock().unwrap().len(), 2);
            assert_eq!(link.checks.load(Ordering::Relaxed), 0);
            assert!(!r.gateway.services().with(|table, _| table.needs_save()));
            assert_eq!(r.post(CHAT, request("group/team")).await.status(), 200);
            let route = cases::route(&r);
            assert_eq!(route.tries.len(), 2, "{path}: {route:?}");
            assert_eq!(route.tries[0].result.fail, Some(Failure::Offline), "{path}");
            assert!(!route.tries[0].result.rested && !r.resting(0));
            assert_eq!(link.checks.load(Ordering::Relaxed), 1);
        }
    }
}

#[tokio::test]
async fn proxy_failure_and_http_502_are_not_local_disconnects() {
    let link = Arc::new(Link::default());
    link.replies.lock().unwrap().extend([
        Err(NetworkError::Proxy),
        Ok((502, "dial tcp refused")),
        Ok(OK),
    ]);
    let r = rig(&link, |_| {}).await;
    assert_eq!(r.post(CHAT, request("a/m")).await.status(), 502);
    assert!(!r.resting(0));
    assert_eq!(
        cases::route(&r).tries[0].result.fail,
        Some(Failure::Transport)
    );
    assert_eq!(r.post(CHAT, request("group/team")).await.status(), 200);
    let route = cases::route(&r);
    assert_eq!(route.tries.len(), 2);
    assert_eq!(route.tries[0].result.status, 502);
    assert!(r.resting(0));
    assert_eq!(link.checks.load(Ordering::Relaxed), 0);
}

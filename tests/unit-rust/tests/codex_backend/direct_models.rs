use super::*;
use crate::live::NetworkError;
use axum::http::{HeaderValue, Method, StatusCode};
use futures_util::future::BoxFuture;
use std::future::{pending, ready};
use tokio::sync::oneshot;

struct Offline;
impl Network for Offline {
    fn send_until<'a>(
        &'a self,
        _: reqwest::Request,
        _: Option<&'a str>,
        _: Instant,
    ) -> BoxFuture<'a, Result<reqwest::Response, NetworkError>> {
        panic!("cache-state test tried to send upstream")
    }
    fn retire(&self, _: &reqwest::Url, _: Option<&str>) {}
}

struct Scope {
    generation: Arc<Generation>,
    network: Arc<dyn Network>,
}
impl Scope {
    fn new() -> Self {
        Self {
            generation: Frame::explicit(Default::default()).generation,
            network: Arc::new(Offline),
        }
    }
    fn key(&self, byte: u8) -> Key {
        Key {
            digest: [byte; 32],
            generation: Arc::downgrade(&self.generation),
            network: Arc::downgrade(&self.network),
        }
    }
}

fn list(body: &[u8]) -> List {
    Arc::new(Buffered {
        status: StatusCode::OK,
        headers: HeaderMap::new(),
        body: body.to_vec(),
    })
}

async fn settled(cache: &Cache) {
    tokio::time::timeout(WAIT, async {
        while cache.lock().flights != 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
}

#[test]
fn digest_varies_with_caller_token_seat_query_target_and_forwarded_headers() {
    let cache = Cache::default();
    let h = |token, seat, version| {
        let mut headers = HeaderMap::new();
        for (key, value) in [
            ("authorization", token),
            ("chatgpt-account-id", seat),
            ("version", version),
        ] {
            headers.insert(key, HeaderValue::from_static(value));
        }
        headers
    };
    let digest = |caller, query, headers: &HeaderMap| {
        let req = upstream::relay(
            upstream::Relay {
                method: Method::GET,
                rest: "/models",
                query,
                headers,
            },
            Vec::new(),
            None,
        )
        .unwrap();
        cache.digest(caller, query, &req.request).unwrap()
    };
    let a = h("Bearer token-a", "one", "v1");
    let original = digest("caller-one", "v=1&f=a%2Fb", &a);
    for (caller, query, headers) in [
        ("caller-two", "v=1&f=a%2Fb", a.clone()),
        ("caller-one", "v=1&f=a/b", a.clone()),
        ("caller-one", "f=a%2Fb&v=1", a.clone()),
        (
            "caller-one",
            "v=1&f=a%2Fb",
            h("Bearer token-b", "one", "v1"),
        ),
        (
            "caller-one",
            "v=1&f=a%2Fb",
            h("Bearer token-a", "two", "v1"),
        ),
        (
            "caller-one",
            "v=1&f=a%2Fb",
            h("Bearer token-a", "one", "v2"),
        ),
    ] {
        assert_ne!(digest(caller, query, &headers), original);
    }
    let mut validators = a.clone();
    validators.insert("if-none-match", HeaderValue::from_static("client-etag"));
    assert_eq!(digest("caller-one", "v=1&f=a%2Fb", &validators), original);
    let mut req = upstream::relay(
        upstream::Relay {
            method: Method::GET,
            rest: "/models",
            query: "v=1&f=a%2Fb",
            headers: &a,
        },
        Vec::new(),
        None,
    )
    .unwrap()
    .request;
    req.url_mut().set_host(Some("fixture.invalid")).unwrap();
    assert_ne!(
        cache.digest("caller-one", "v=1&f=a%2Fb", &req).unwrap(),
        original
    );
}

#[tokio::test(start_paused = true)]
async fn slow_read_has_one_flight_and_outlives_cancelled_waiters() {
    let cache = Arc::new(Cache::default());
    let scope = Scope::new();
    let (started, reached) = oneshot::channel();
    let (release, blocked) = oneshot::channel();
    let leader = tokio::spawn({
        let cache = cache.clone();
        let key = scope.key(0);
        async move {
            cache
                .get(key, async move {
                    started.send(()).unwrap();
                    Some(blocked.await.unwrap())
                })
                .await
        }
    });
    reached.await.unwrap();
    leader.abort();
    assert!(leader.await.unwrap_err().is_cancelled());
    let waiters =
        (0..19).map(|_| cache.get(scope.key(0), async { panic!("duplicate model fetch") }));
    assert!(
        futures_util::future::join_all(waiters)
            .await
            .into_iter()
            .all(|reply| reply.is_none())
    );
    assert_eq!(cache.lock().flights, 1);
    let fresh = list(br#"{"models":[{"slug":"live"}]}"#);
    release.send(fresh.clone()).unwrap();
    settled(&cache).await;
    let result = cache
        .get(scope.key(0), async { panic!("fresh hit went upstream") })
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&result, &fresh));
}

#[tokio::test(start_paused = true)]
async fn stale_failure_keeps_last_list_empty_replaces_it_and_denial_clears_it() {
    let cache = Arc::new(Cache::default());
    let scope = Scope::new();
    let old = list(br#"{"models":[{"slug":"old"}]}"#);
    cache
        .get(scope.key(0), ready(Some(old.clone())))
        .await
        .unwrap();
    tokio::time::advance(FRESH).await;
    let stale = cache.get(scope.key(0), ready(None)).await.unwrap();
    assert!(Arc::ptr_eq(&stale, &old));
    settled(&cache).await;
    let empty = list(br#"{"models":[]}"#);
    assert!(valid(&empty));
    assert!(!valid(&list(br#"{"models":null}"#)));
    let stale = cache
        .get(scope.key(0), ready(Some(empty.clone())))
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&stale, &old));
    settled(&cache).await;
    let current = cache
        .get(scope.key(0), async { panic!("empty success is fresh") })
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&current, &empty));
    tokio::time::advance(FRESH).await;
    let rejected = Arc::new(Buffered {
        status: StatusCode::UNAUTHORIZED,
        headers: HeaderMap::new(),
        body: b"{}".to_vec(),
    });
    cache
        .get(scope.key(0), ready(Some(rejected.clone())))
        .await
        .unwrap();
    settled(&cache).await;
    let reply = cache
        .get(scope.key(0), ready(Some(rejected)))
        .await
        .unwrap();
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert!(cache.get(scope.key(0), ready(None)).await.is_none());
}

#[tokio::test(start_paused = true)]
async fn reload_never_shares_cache_or_an_in_flight_result_across_generations() {
    let cache = Arc::new(Cache::default());
    let scope = Scope::new();
    let first = list(br#"{"models":[{"slug":"one"}]}"#);
    cache
        .get(scope.key(0), ready(Some(first.clone())))
        .await
        .unwrap();
    let new_network = Scope {
        generation: scope.generation.clone(),
        network: Arc::new(Offline),
    };
    assert!(cache.get(new_network.key(0), ready(None)).await.is_none());
    let new_generation = Scope {
        generation: Scope::new().generation,
        network: scope.network.clone(),
    };
    let later = list(br#"{"models":[{"slug":"two"}]}"#);
    let current = cache
        .get(new_generation.key(0), ready(Some(later.clone())))
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&current, &later));
    tokio::time::advance(FRESH).await;
    let (release, stop) = oneshot::channel();
    let stale = cache
        .get(scope.key(0), async move { stop.await.ok() })
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&stale, &first));
    assert!(
        cache
            .get(new_generation.key(0), ready(None))
            .await
            .is_some()
    );
    drop(scope);
    release.send(first).unwrap();
    settled(&cache).await;
    let current = cache.get(new_generation.key(0), ready(None)).await.unwrap();
    assert!(Arc::ptr_eq(&current, &later));
    assert!(
        cache
            .lock()
            .entries
            .iter()
            .all(|row| row.key.generation.strong_count() != 0)
    );
}

#[tokio::test(start_paused = true)]
async fn paused_flights_and_cached_entries_and_payload_bytes_are_bounded() {
    let cache = Arc::new(Cache::default());
    let scope = Scope::new();
    let mut senders = Vec::new();
    for byte in 0..FLIGHTS as u8 {
        let (send, receive) = oneshot::channel();
        senders.push(send);
        assert!(
            cache
                .get(scope.key(byte), async move { receive.await.ok() })
                .await
                .is_none()
        );
    }
    assert!(cache.get(scope.key(100), pending()).await.is_none());
    assert_eq!(cache.lock().flights, FLIGHTS);
    drop(senders);
    settled(&cache).await;
    for byte in 0..=ENTRIES as u8 {
        assert!(cache.get(scope.key(byte), ready(None)).await.is_none());
    }
    assert_eq!(cache.lock().entries.len(), ENTRIES);
    for byte in 0..3 {
        let mut body = Vec::with_capacity(BODY);
        body.extend_from_slice(b"{\"models\":[]}");
        let large = Arc::new(Buffered {
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            body,
        });
        cache
            .get(scope.key(byte), ready(Some(large)))
            .await
            .unwrap();
        tokio::time::advance(Duration::from_millis(1)).await;
    }
    let state = cache.lock();
    let retained: Vec<_> = state
        .entries
        .iter()
        .filter_map(|row| row.list.as_ref().map(|(_, list)| charge(list)))
        .collect();
    assert_eq!(retained.len(), 2);
    assert!(retained.iter().sum::<usize>() <= BYTES);
}

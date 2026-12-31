use super::*;
use futures_util::future::BoxFuture;
use moepie_core::{accounts::AccountKey, quotas::Failure};
use moepie_gateway::{
    Gateway, Services, Sockets,
    live::{Accounts, Frame, Generation},
    own::quotas::{Reader, Reading, Request},
    plan::{Account, Readings},
};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

#[derive(Default)]
struct Probe {
    in_cache: Notify,
    release: Notify,
    refreshes: AtomicUsize,
}

impl Accounts for Probe {
    fn readings<'a>(&'a self, _: &'a Generation, _: Timestamp) -> BoxFuture<'a, Option<Readings>> {
        Box::pin(async {
            let mut pool = Readings::default();
            pool.accounts.insert(
                "pool".into(),
                vec![Account {
                    id: "one".into(),
                    user: "North".into(),
                    agent: "pool".into(),
                    ..Default::default()
                }],
            );
            Some(pool)
        })
    }
}

impl Reader for Probe {
    fn sample<'a>(
        &'a self,
        _: &'a Frame,
        seat: &'a AccountKey,
        _: &'a str,
        mode: Request,
    ) -> BoxFuture<'a, Result<Option<Reading>, Failure>> {
        Box::pin(async move {
            assert_eq!(seat.id, "one");
            let card = |used| Card {
                windows: vec![Window {
                    name: "week".into(),
                    used,
                    ..Default::default()
                }],
                ..Default::default()
            };
            match mode {
                Request::Cached => {
                    self.in_cache.notify_one();
                    self.release.notified().await;
                    Ok(Some(Reading::Cached(card(92.))))
                }
                Request::Refresh => {
                    self.refreshes.fetch_add(1, Ordering::SeqCst);
                    Ok(Some(Reading::Fresh(card(17.))))
                }
                _ => panic!("asked must not read automatically"),
            }
        })
    }
}

#[tokio::test]
async fn f1c_r4_cached_read_does_not_take_the_manual_subscription_refresh() {
    let probe = Arc::new(Probe::default());
    let mut p = ProviderSettings::new("pool");
    p.account_only = true;
    p.models.push("m".into());
    let mut frame = wire_reader::frame(p, 1);
    let generation = &mut Arc::get_mut(&mut frame).unwrap().generation;
    Arc::make_mut(&mut Arc::get_mut(generation).unwrap().settings).quota_reads_asked = true;
    let mut services = Services::memory(Arc::new(SystemClock));
    services.accounts = Some(probe.clone());
    services.quota_reader = Some(probe.clone());
    let gateway = Gateway::listen(
        move || frame.clone(),
        Sockets::default(),
        client(),
        services,
    );
    let inbound = socket().await;
    let url = format!("http://{}/v1/magpie/quotas", address(&inbound));
    let routes = moepie_gateway::routes(gateway);
    let task = tokio::spawn(async move {
        axum::serve(
            inbound,
            routes.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    let http = client();
    let refresh = || http.post(format!("{url}/refresh?provider=pool&user=North"));
    let result = timeout(Duration::from_secs(5), async {
        let (get, post) = tokio::join!(http.get(&url).send(), async {
            probe.in_cache.notified().await;
            let first = refresh().send().await;
            probe.release.notify_one();
            first
        });
        (get, post, refresh().send().await)
    })
    .await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let (get, first, repeated) = result.unwrap();
    assert_eq!(probe.refreshes.load(Ordering::SeqCst), 1);
    for response in [get, first, repeated] {
        let response = response.unwrap();
        assert_eq!(response.status(), 200);
        let data: Value = response.json().await.unwrap();
        assert_eq!(data["data"][0]["windows"][0]["used"], 17.0);
    }
}

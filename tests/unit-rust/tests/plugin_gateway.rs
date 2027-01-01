#[path = "../../plugin-host/gateway.rs"]
mod gateway;
#[path = "support/keyed.rs"]
mod keyed;
#[path = "../../plugin-host/serving.rs"]
mod serving;

use axum::Router;
use moepie_core::{
    access::{Edit, KeyStore, NewKey},
    catalog,
    clock::{Clock, SystemClock, Timestamp},
    providers::{GatewayConfig, ProviderSettings},
    routes::groups,
};
use moepie_gateway::{
    Gateway, Services,
    live::{Accounts, Frame, Generation},
    plan::{Account, Readings},
};
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{net::TcpListener, task::JoinHandle};

async fn listen(app: Router) -> (String, JoinHandle<std::io::Result<()>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    assert!(!matches!(address.port(), 3425 | 3430));
    let job = tokio::spawn(
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .into_future(),
    );
    (format!("http://{address}"), job)
}
fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap()
}

struct HostAccounts;
impl Accounts for HostAccounts {
    fn readings<'a>(
        &'a self,
        _: &'a Generation,
        _: Timestamp,
    ) -> futures_util::future::BoxFuture<'a, Option<Readings>> {
        Box::pin(async {
            let mut out = Readings::default();
            let seats = [
                ("a", Some(vec!["left".to_owned()])),
                ("b", Some(vec!["right".to_owned()])),
                ("empty", Some(vec![])),
                ("any", None),
            ];
            out.accounts.insert(
                "fixture".into(),
                seats
                    .into_iter()
                    .map(|(id, listed)| Account {
                        agent: "plugin:fixture".into(),
                        id: id.into(),
                        user: format!("user-{id}"),
                        label: format!("alias-{id}"),
                        listed,
                        weight: 1,
                        ..Default::default()
                    })
                    .collect(),
            );
            Some(out)
        })
    }
}

#[tokio::test]
async fn listed_seats_show_only_their_models_and_obey_restricted_grants() {
    let s = TestSandbox::new();
    let mut config = GatewayConfig::default();
    let mut p = ProviderSettings::new("fixture");
    p.account_only = true;
    config.providers.providers.push(p);
    let mut g = Arc::try_unwrap(Frame::explicit(config).generation)
        .ok()
        .unwrap();
    let live = catalog::Live {
        models: ["left", "right"]
            .map(|id| catalog::Model {
                id: id.into(),
                ..Default::default()
            })
            .into(),
        ..Default::default()
    };
    let now = SystemClock.now();
    let (catalog, metadata) = catalog::Snapshot::build_shared(
        &g.providers,
        &g.settings.preferences,
        Default::default(),
        &[("fixture".into(), live)].into(),
        now,
    )
    .unwrap();
    g.catalog = Arc::new(catalog);
    let inputs = groups::Inputs {
        catalog: g.catalog.clone(),
        providers: g.providers.clone(),
        metadata,
        now,
        preferences: Default::default(),
        defaults: Default::default(),
    };
    g.groups = Arc::new(groups::Snapshot::build_with_accounts(
        inputs,
        Default::default(),
        &["fixture".into()].into(),
    ));
    // A plugin publishes account-only chat models without a conversation URL.
    // That alone must never turn it into a dedicated decision provider.
    assert_eq!(
        g.groups.member_id("fixture/left", &[]),
        Ok("fixture/left".into())
    );
    let chat = g.groups.check(groups::Group {
        id: "plugin-chat".into(),
        members: vec!["fixture/left".into(), "fixture/right".into()],
        levels: vec!["low".into(), "high".into()],
        ..Default::default()
    });
    assert!(chat.is_ok(), "plugin chat group rejected: {chat:?}");
    assert_eq!(chat.unwrap().levels, ["low", "high"]);
    let frame = Arc::new(Frame::new(Arc::new(g), None));
    let mut services = Services::memory(Arc::new(SystemClock));
    services.accounts = Some(Arc::new(HostAccounts));
    let gateway = Gateway::listen(
        move || frame.clone(),
        Default::default(),
        client(),
        services,
    );
    let keys = KeyStore::create(&s.path("keys.json")).unwrap();
    let key = keys.add("fixture", NewKey::Generated).unwrap();
    keyed::edit(&keys, &key, Edit::Quotas(true), now);
    let (base, task) = listen(keyed::with_key(&gateway, keys.clone(), &key)).await;
    let read = || async {
        let reply = client()
            .get(format!("{base}/v1/magpie/accounts?models=1"))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200);
        reply.json::<Value>().await.unwrap()["data"]
            .as_array()
            .unwrap()
            .clone()
    };
    let rows = read().await;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["pin"], "fixture/a");
    assert_eq!(rows[0]["label"], "alias-a");
    assert_eq!(rows[0]["models"], json!(["left"]));
    assert_eq!(rows[1]["models"], json!(["right"]));
    assert!(rows[2].get("models").is_none());
    assert_eq!(rows[3]["models"], json!(["left", "right"]));
    keyed::edit(&keys, &key, Edit::Models(vec!["fixture/left".into()]), now);
    let limited = read().await;
    assert_eq!(limited.len(), 2);
    assert_eq!(limited[0]["pin"], "fixture/a");
    assert_eq!(limited[1]["pin"], "fixture/any");
    assert!(limited.iter().all(|row| row["models"] == json!(["left"])));
    task.abort();
    gateway.services().shutdown().await.unwrap();
}

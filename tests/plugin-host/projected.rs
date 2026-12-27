use super::*;
use listed::{Listed, Published};
use moepie_core::{
    catalog,
    clock::{SystemClock, Timestamp},
    providers::{ProviderSet, ProviderSettings},
};
use projection::Projection;
use serde_json::json;
use std::collections::HashMap;

fn set(rows: Vec<ProviderSettings>) -> Arc<ProviderSet> {
    Arc::new(ProviderSet {
        version: ProviderSet::VERSION,
        providers: rows,
    })
}
fn project(
    s: &TestSandbox,
    published: &Arc<Published>,
    mut providers: Arc<ProviderSet>,
) -> Arc<Projection> {
    Projection::build(
        published.clone(),
        s.home(),
        Arc::new(SystemClock),
        Timestamp::now(),
        &mut providers,
        &mut HashMap::new(),
    )
}
fn directory() -> Arc<Published> {
    let mut directory = Published::default();
    directory.providers.push(rpc::Provider {
        id: "local".into(),
        accounts: vec![
            rpc::Account {
                key: "local".into(),
                account_id: "same".into(),
                ..Default::default()
            },
            rpc::Account {
                key: "local#b".into(),
                account_id: "same".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    Arc::new(directory)
}

#[test]
fn collisions_never_displace_users_or_select_an_ambiguous_pin() {
    let s = TestSandbox::new();
    let p = directory();
    let foreign = ProviderSettings::new("local");
    let suffixed = project(&s, &p, set(vec![foreign.clone()]));
    assert!(suffixed.owns("local-plugin") && !suffixed.owns("local"));
    let both = project(
        &s,
        &p,
        set(vec![foreign, ProviderSettings::new("local-plugin")]),
    );
    assert_eq!(both.providers().count(), 0);
    let first = project(&s, &p, set(vec![]));
    let seats = &first.accounts().unwrap().accounts["local"];
    assert_eq!(seats[0].login.user, "same");
    assert_eq!(seats[1].login.user, "same (b)");
    assert_ne!(seats[0].login.key, seats[1].login.key);
    assert!(first.target(&seats[0].login.key).is_none());
    assert!(!s.path("logins.json").exists());
    let mut prefs = ProviderSettings::new("local");
    prefs.account_only = true;
    prefs.accounts.insert(
        "accountNames".into(),
        serde_json::value::to_raw_value(&json!({"same":"same (b)"})).unwrap(),
    );
    let aliases = project(&s, &p, set(vec![prefs]));
    assert!(aliases.accounts().unwrap().unavailable.contains("local"));
    for (id, home) in [("dupe", "local#b"), ("other", "local")] {
        fs::write(
            s.path("logins.json"),
            json!([
                {"id":"Dupe","agent":"plugin:local","home":"local","user":"one","on":true},
                {"id":id,"agent":"plugin:local","home":home,"user":"two","on":true}
            ])
            .to_string(),
        )
        .unwrap();
        assert!(
            project(&s, &p, set(vec![]))
                .accounts()
                .unwrap()
                .unavailable
                .contains("local")
        );
    }
}

#[tokio::test]
async fn home_is_exact_and_saved_order_and_limits_survive_real_publication() {
    let s = TestSandbox::new();
    let host = host(&s);
    let mut init = init(&s);
    fs::write(&init.plugins[0].target, include_bytes!("local-provider.ts")).unwrap();
    fs::write(
        s.path("data/plugin-auth.json"),
        json!({
            "local-demo":{"type":"api","key":"fixture-a"},
            "local-demo#b":{"type":"api","key":"fixture-b"}
        })
        .to_string(),
    )
    .unwrap();
    let saved = json!([
        {"id":"other","agent":"local-demo","home":"local-demo","user":"foreign"},
        {"id":"a","agent":"plugin:local-demo","home":"local-demo","user":"alpha","on":true,"paused":true},
        {"id":"b","agent":"plugin:local-demo","home":"local-demo#b","user":"beta","first":true,"on":false}
    ]).to_string();
    fs::write(s.path("logins.json"), &saved).unwrap();
    let mut config = ProviderSettings::new("local-demo");
    config.account_only = true;
    config.accounts = serde_json::from_value(json!({"accountNames":{"beta":"alias"},"accountModels":{"beta":["demo-b"]},"accountWeights":{"beta":3}})).unwrap();
    let mut providers = set(vec![config]);
    let mut listed = Listed::new(&s.path("data"), &init);
    host.reload(init.clone()).await.unwrap();
    assert!(listed.start(&host, Default::default(), Some(deadline())));
    let published = listed.finish().await.unwrap();
    let mut live = HashMap::new();
    let directory = Projection::build(
        published,
        s.home(),
        Arc::new(SystemClock),
        Timestamp::now(),
        &mut providers,
        &mut live,
    );
    let pool = &directory.accounts().unwrap().accounts["local-demo"];
    assert_eq!(pool.len(), 2);
    let (b, a) = (&pool[0], &pool[1]);
    assert!(!b.enabled() && !a.enabled() && a.login.paused);
    assert_eq!(b.login.key.pin(), "local-demo/b");
    assert_eq!((&b.label[..], b.weight), ("alias", 3));
    assert_eq!(b.models.as_deref().unwrap(), ["demo-b"]);
    assert_eq!(a.login.key.pin(), "local-demo/a");
    assert_eq!(
        live["local-demo"].models[0].tiers,
        ["priority", "ultrafast"]
    );
    let catalog = catalog::Snapshot::build(
        &providers,
        &Default::default(),
        Default::default(),
        &live,
        Timestamp::now(),
    )
    .unwrap();
    assert_eq!(catalog.listing("local-demo").unwrap().available.len(), 2);
    let route = directory.route(&b.login.key, "demo-b").unwrap();
    assert_eq!(route.target.account, "local-demo#b");
    assert_eq!(route.model.native_id(), "native-b");
    assert!(directory.route(&a.login.key, "demo-b").is_none());
    host.reload(init).await.unwrap();
    assert!(directory.route(&b.login.key, "demo-b").is_none());
    assert_eq!(fs::read_to_string(s.path("logins.json")).unwrap(), saved);
    assert!(!s.path("logins.json.bak").exists());
    host.shutdown().await.unwrap();
}

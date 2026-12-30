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
        (s.home(), Arc::new(SystemClock), Timestamp::now()),
        &mut providers,
        &mut HashMap::new(),
        None,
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

#[test]
fn retired_provider_keeps_its_id_for_the_community_package_when_free() {
    let s = TestSandbox::new();
    for (id, spec, occupied, other, expected) in [
        (
            "factory",
            "@magpie-community/opencode-factory-auth@0.1.77",
            false,
            false,
            Some("factory"),
        ),
        (
            "factory",
            "@other/factory",
            false,
            false,
            Some("factory-plugin"),
        ),
        (
            "factory",
            "@magpie-community/opencode-factory-auth@0.1.77",
            true,
            false,
            Some("factory-plugin"),
        ),
        (
            "factory",
            "@magpie-community/opencode-factory-auth@0.1.77",
            true,
            true,
            None,
        ),
        (
            "claude",
            "@other/claude",
            false,
            false,
            Some("claude-plugin"),
        ),
    ] {
        let mut publication = Published::default();
        publication.providers.push(rpc::Provider {
            id: id.into(),
            spec: spec.into(),
            ..Default::default()
        });
        let mut config = Vec::new();
        if occupied {
            config.push(ProviderSettings::new(id));
        }
        if other {
            config.push(ProviderSettings::new(format!("{id}-plugin")));
        }
        let projection = project(&s, &Arc::new(publication), set(config));
        assert_eq!(
            projection.providers().count(),
            usize::from(expected.is_some())
        );
        if let Some(channel) = expected {
            assert!(projection.owns(channel));
        }
    }
}

#[test]
fn same_default_labels_keep_legacy_and_managed_seats_available() {
    let s = TestSandbox::new();
    let a = "a".repeat(32);
    let b = "b".repeat(32);
    let mut config = ProviderSettings::new("local");
    config.account_only = true;
    let user = format!("seat-{b}");
    config.accounts = serde_json::from_value(json!({"accountProxies":{&user: "direct"}})).unwrap();
    let providers = set(vec![config]);
    for (kind, label) in [("api", "API key"), ("oauth", "Signed in")] {
        for first in ["", &a] {
            let slot = |key: &str, seat: &str| rpc::Account {
                key: key.to_owned(),
                seat: seat.to_owned(),
                kind: kind.to_owned(),
                ..Default::default()
            };
            let mut rows = Published::default();
            rows.providers.push(rpc::Provider {
                id: "local".into(),
                accounts: vec![slot("local", first), slot("local#b", &b)],
                ..Default::default()
            });
            let rows = Arc::new(rows);
            let initial = project(&s, &rows, providers.clone());
            let snapshot = initial.accounts().unwrap();
            assert!(
                !snapshot.unavailable.contains("local"),
                "same default labels must not hide the pool"
            );
            let seats = &snapshot.accounts["local"];
            assert_eq!(&seats[0].label, label);
            assert_eq!(seats[1].label, format!("{label} (b)"));
            let target = &seats[1].login;
            assert_eq!(target.key.id, b);
            assert_eq!(target.user, format!("seat-{b}"));
            assert_eq!(initial.proxies(&providers)["local"]["local#b"], "direct");
            let reopened = project(&s, &rows, providers.clone());
            assert_eq!(
                reopened.accounts().unwrap().accounts["local"][1].login.key,
                target.key
            );
        }
    }
    assert!(!s.path("logins.json").exists());
}

#[test]
fn managed_primary_disambiguates_a_saved_legacy_default_without_changing_its_identity() {
    let s = TestSandbox::new();
    let saved = json!([{"id":"legacy","agent":"plugin:local","home":"local#old","user":"API key","on":true}]).to_string();
    fs::write(s.path("logins.json"), &saved).unwrap();
    let mut rows = managed(&"a".repeat(32), "");
    let slots = &mut Arc::get_mut(&mut rows).unwrap().providers[0].accounts;
    slots[0].kind = "api".into();
    slots.push(rpc::Account {
        key: "local#old".into(),
        kind: "api".into(),
        ..Default::default()
    });
    let mut p = ProviderSettings::new("local");
    p.account_only = true;
    p.accounts = serde_json::from_value(json!({"accountProxies":{"API key":"direct"}})).unwrap();
    let providers = set(vec![p]);
    let projection = project(&s, &rows, providers.clone());
    let snap = projection.accounts().unwrap();
    assert!(
        !snap.unavailable.contains("local"),
        "saved legacy default must not hide a managed primary"
    );
    let seats = &snap.accounts["local"];
    assert_eq!(seats.len(), 2);
    assert_eq!(seats[0].login.key.id, "legacy");
    assert_eq!(seats[0].login.user, "API key");
    assert_eq!(seats[0].label, "API key");
    assert_eq!(seats[1].login.key.id, "a".repeat(32));
    assert_eq!(seats[1].label, "API key (aaaaaaaa)");
    let proxies = projection.proxies(&providers);
    assert_eq!(proxies["local"]["local#old"], "direct");
    assert_eq!(proxies["local"]["local"], "");
    assert_eq!(fs::read_to_string(s.path("logins.json")).unwrap(), saved);
}

fn managed(seat: &str, name: &str) -> Arc<Published> {
    let mut row = Published::default();
    row.providers.push(rpc::Provider {
        id: "local".into(),
        accounts: vec![rpc::Account {
            key: "local".into(),
            account_id: name.into(),
            seat: seat.into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    Arc::new(row)
}

#[test]
fn reused_home_and_label_do_not_reuse_preferences_or_proxy() {
    use moepie_core::logins::proxy::Route;
    let s = TestSandbox::new();
    let a = "a".repeat(32);
    let b = "b".repeat(32);
    let work = format!("seat-{a}");
    let mut p = ProviderSettings::new("local");
    p.account_only = true;
    p.accounts = serde_json::from_value(json!({
        "accountNames":{&work:"alias", "same":"legacy"},
        "accountModels":{&work:["allowed"],"same":["legacy-only"]},
        "accountWeights":{&work:5,"same":9},
        "accountProxies":{&work:"direct", "same":"direct"}
    }))
    .unwrap();
    p.billing = serde_json::from_value(json!({"accountCaps":{&work:80, "same":70}})).unwrap();
    let saved =
        json!([{"id":"legacy","agent":"plugin:local","home":"local","user":"same","on":false}])
            .to_string();
    fs::write(s.path("logins.json"), &saved).unwrap();
    let providers = set(vec![p.clone()]);
    let row = |seat: &str, name: &str| {
        project(&s, &managed(seat, name), providers.clone())
            .accounts()
            .unwrap()
            .accounts["local"][0]
            .clone()
    };
    let initial = project(&s, &managed(&a, "same"), providers.clone());
    let replaced = project(&s, &managed(&b, "same"), providers.clone());
    assert_eq!(initial.proxies(&providers)["local"]["local"], "direct");
    assert_eq!(replaced.proxies(&providers)["local"]["local"], "");
    let old = row("", "same");
    assert_eq!(old.login.key.pin(), "local/legacy");
    assert!(!old.enabled());
    for label in ["same", "renamed"] {
        let current = row(&a, label);
        assert_eq!(current.login.key.pin(), format!("local/{a}"));
        assert_eq!(current.login.user, work);
        assert_eq!(current.label, "alias");
        assert_eq!((current.weight, current.caps.percent), (5, 80));
        assert_eq!(current.models.unwrap(), ["allowed"]);
        assert_eq!(
            Route::choose(&p, Some(&current.login.user), None)
                .unwrap()
                .choice(),
            Some("direct")
        );
    }
    let other = row(&b, "same");
    assert!(other.enabled());
    assert_eq!(other.login.key.pin(), format!("local/{b}"));
    assert_eq!(other.login.user, format!("seat-{b}"));
    assert_eq!(other.label, "same");
    assert_eq!((other.weight, other.caps.percent), (1, 0));
    assert_eq!(other.models, None);
    assert_eq!(
        Route::choose(&p, Some(&other.login.user), None)
            .unwrap()
            .choice(),
        None
    );
    assert_eq!(row(&b, "renamed").label, "renamed");
    let mut conflicting = managed(&b, "same");
    Arc::get_mut(&mut conflicting).unwrap().providers[0]
        .accounts
        .push(rpc::Account {
            key: "local#extra".into(),
            account_id: "same".into(),
            seat: "c".repeat(32),
            ..Default::default()
        });
    let mut explicit_alias = p.clone();
    let alias_owner = format!("seat-{}", "c".repeat(32));
    explicit_alias.accounts.insert(
        "accountNames".into(),
        serde_json::value::to_raw_value(&json!({&alias_owner:"same"})).unwrap(),
    );
    assert!(
        project(&s, &conflicting, set(vec![explicit_alias]))
            .accounts()
            .unwrap()
            .unavailable
            .contains("local")
    );
    assert_eq!(fs::read_to_string(s.path("logins.json")).unwrap(), saved);
}

#[test]
fn nonce_lapse_matches_the_raw_agent_exact_seat_and_home() {
    let s = TestSandbox::new();
    let current = "a".repeat(32);
    let previous = "b".repeat(32);
    let user = format!("seat-{current}");
    let mut plugin = ProviderSettings::new("local-plugin");
    plugin.account_only = true;
    plugin.accounts = serde_json::from_value(json!({"accountNames":{&user:"manual alias"},
        "accountWeights":{&user:7},"accountProxies":{&user:"direct"}}))
    .unwrap();
    let providers = set(vec![ProviderSettings::new("local"), plugin]);
    let cases = [
        ("plugin:local", current.as_str(), "local", true),
        ("plugin:local", previous.as_str(), "local", false),
        ("plugin:local", current.as_str(), "local#other", false),
        ("plugin:local-plugin", current.as_str(), "local", false),
    ];
    for (agent, id, home, matches) in cases {
        let saved = json!([{"agent":agent,"id":id,"home":home,"user":&user,
            "on":true,"paused":true,"lapsed":"Sign in again","future":{"v":[1,2]}}])
        .to_string();
        fs::write(s.path("logins.json"), &saved).unwrap();
        let projection = project(&s, &managed(&current, "renamed"), providers.clone());
        let rows = &projection.accounts().unwrap().accounts["local-plugin"];
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.login.key.id, current);
        assert_eq!(row.login.user, user);
        assert_eq!(row.login.agent, "plugin:local");
        assert_eq!(
            row.login.lapsed.is_some(),
            matches,
            "row {agent}/{id}/{home}"
        );
        assert_eq!(row.login.paused, matches);
        assert_eq!((row.label.as_str(), row.weight), ("manual alias", 7));
        assert_eq!(projection.proxies(&providers)["local"]["local"], "direct");
        assert_eq!(fs::read_to_string(s.path("logins.json")).unwrap(), saved);
    }
}

#[test]
fn only_public_keyless_methods_can_supply_a_seat_when_discovery_is_disabled() {
    let s = TestSandbox::new();
    let settings = s.path("settings.json");
    fs::write(&settings, r#"{"noAccountDiscovery":true}"#).unwrap();
    for name in ["logins.json", "logins.json.bak", "plugin-auth.json"] {
        fs::create_dir(s.path(name)).unwrap();
    }
    let mut publication = managed("", "free");
    let entry = Arc::get_mut(&mut publication)
        .unwrap()
        .providers
        .first_mut()
        .unwrap();
    let item = &mut entry.accounts[0];
    item.public = true;
    item.kind = "api".into();
    item.binding = "public-only".into();
    let mut p = ProviderSettings::new("local");
    p.account_only = true;
    p.accounts = serde_json::from_value(
        json!({"accountModels":{"free":["one"]}, "accountProxies":{"free":"direct"}}),
    )
    .unwrap();
    let pool = |directory: &Arc<Published>, p: &ProviderSettings| {
        let d = project(&s, directory, set(vec![p.clone()]));
        d.accounts()
            .and_then(|a| a.accounts.get("local"))
            .cloned()
            .unwrap_or_default()
    };
    assert!(pool(&publication, &p).is_empty());
    let keyless = rpc::Method {
        kind: "api".into(),
        keyless: true,
        ..Default::default()
    };
    Arc::get_mut(&mut publication).unwrap().providers[0]
        .methods
        .push(keyless);
    let providers = set(vec![p.clone()]);
    let projection = project(&s, &publication, providers.clone());
    assert_eq!(projection.proxies(&providers)["local"]["local"], "direct");
    drop(projection);
    let allowed = pool(&publication, &p);
    assert_eq!(allowed.len(), 1);
    assert!(allowed[0].login.active && allowed[0].enabled());
    assert_eq!(allowed[0].models.as_deref().unwrap(), ["one"]);
    assert_eq!(
        moepie_core::logins::proxy::Route::choose(&p, Some(&allowed[0].login.user), None)
            .unwrap()
            .choice(),
        Some("direct")
    );
    let mut bad = p.clone();
    bad.accounts = serde_json::from_value(json!({"accountModels":42})).unwrap();
    assert!(pool(&publication, &bad).is_empty());
    Arc::get_mut(&mut publication).unwrap().providers[0]
        .methods
        .push(rpc::Method {
            kind: "oauth".into(),
            ..Default::default()
        });
    assert!(pool(&publication, &p).is_empty());
    Arc::get_mut(&mut publication).unwrap().providers[0]
        .methods
        .pop();
    fs::write(&settings, r#"{"noAccountDiscovery":"bad"}"#).unwrap();
    assert!(moepie_core::accounts::discovery_disabled(s.home()).is_err());
    assert!(pool(&publication, &p).is_empty());
    fs::write(&settings, r#"{"noAccountDiscovery":true}"#).unwrap();
    Arc::get_mut(&mut publication).unwrap().providers[0].accounts[0].public = false;
    assert!(pool(&publication, &p).is_empty());
}

const LAPSE_SEAT: &str = "8cb3c9ff4493fce42a03059d76765698";

async fn lapse_listing(s: &TestSandbox, said: &str) -> (Host, Arc<Published>) {
    let host = host(s);
    let init = init(s);
    fs::write(
        &init.plugins[0].target,
        format!(
            r#"export default () => ({{ auth: {{ provider: 'local' }},
          provider: {{ id: 'local', models() {{ throw {{ signIn: '{said}' }}; }} }},
        }});"#
        ),
    )
    .unwrap();
    let root = s.path("data");
    fs::write(
        root.join("plugin-auth.json"),
        r#"{"local":{"type":"api","key":"fixture-private-saved","__moepieSeat":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"}}"#,
    )
    .unwrap();
    let mut listed = Listed::new(&root, &init);
    host.reload(init).await.unwrap();
    assert!(listed.start(&host, Default::default(), Some(deadline())));
    let published = listed.finish().await.unwrap();
    assert_eq!(published.providers[0].accounts[0].seat, LAPSE_SEAT);
    (host, published)
}

async fn next_sign_in(published: &Published) -> Option<rpc::SignInNotice> {
    timeout(Duration::from_secs(3), async {
        loop {
            if let Some(pending) = published.take_sign_in().into_iter().next() {
                break pending;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .ok()
}

#[tokio::test]
async fn plugin_sign_in_retries_only_after_the_legacy_auth_marker_is_removed() {
    let s = TestSandbox::new();
    let (host, published) = lapse_listing(&s, "renewed").await;
    let root = s.path("data");
    let logins = root.join("logins.json");
    let marker = root.join("plugin-auth.json.lock");
    let original = json!([{"id":LAPSE_SEAT,"agent":"plugin:local","home":"local",
        "user":"example", "on":true, "lapsed":"Sign in again", "future":[1,2]}]);
    fs::write(&logins, original.to_string()).unwrap();
    fs::write(&marker, "legacy writer").unwrap();
    let writer = fs::OpenOptions::new().write(true).open(&marker).unwrap();
    writer
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(11))
        .unwrap();
    let modified = writer.metadata().unwrap().modified().unwrap();
    drop(writer);
    let [notice]: [_; 1] = published.take_sign_in().try_into().ok().unwrap();
    assert!(
        published
            .note_sign_in(&root, Arc::new(SystemClock), &notice, || true)
            .is_err()
    );
    assert_eq!(fs::read_to_string(&marker).unwrap(), "legacy writer");
    assert_eq!(fs::metadata(&marker).unwrap().modified().unwrap(), modified);
    assert_eq!(fs::read_to_string(&logins).unwrap(), original.to_string());
    fs::remove_file(&marker).unwrap();

    let wrote = next_sign_in(&published).await.map(|retried| {
        assert_eq!(retried.binding(), notice.binding());
        published.note_sign_in(&root, Arc::new(SystemClock), &retried, || true)
    });
    host.shutdown().await.unwrap();
    assert_eq!(
        wrote.expect("the busy write discarded the notice"),
        Ok(true)
    );
    let mut expected = original;
    expected[0].as_object_mut().unwrap().remove("lapsed");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(logins).unwrap()).unwrap(),
        expected
    );
}

#[tokio::test]
async fn plugin_sign_in_retry_rechecks_the_auth_version_even_with_the_same_bytes() {
    let s = TestSandbox::new();
    let (host, published) = lapse_listing(&s, "expired").await;
    let root = s.path("data");
    let auth = root.join("plugin-auth.json");
    let marker = root.join("plugin-auth.json.lock");
    let original = fs::read(&auth).unwrap();
    fs::write(&marker, "synthetic active writer").unwrap();
    let [notice]: [_; 1] = published.take_sign_in().try_into().ok().unwrap();
    assert_eq!(
        published.note_sign_in(&root, Arc::new(SystemClock), &notice, || true),
        Err(moepie_core::accounts::Error::Conflict)
    );
    let file = fs::OpenOptions::new().write(true).open(&auth).unwrap();
    let before = file.metadata().unwrap().modified().unwrap();
    file.set_modified(before + Duration::from_secs(2)).unwrap();
    drop(file);
    assert_eq!(fs::read(&auth).unwrap(), original);
    fs::remove_file(marker).unwrap();
    let retried = next_sign_in(&published).await.unwrap();
    assert_eq!(
        published.note_sign_in(&root, Arc::new(SystemClock), &retried, || true),
        Err(moepie_core::accounts::Error::Conflict)
    );
    assert!(!root.join("logins.json").exists());
    assert!(!root.join("logins.json.bak").exists());
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn plugin_sign_in_cannot_insert_a_pin_owned_by_an_unlisted_home() {
    let s = TestSandbox::new();
    let (host, published) = lapse_listing(&s, "expired").await;
    let root = s.path("data");
    let logins = root.join("logins.json");
    let original = json!([{"id":LAPSE_SEAT.to_ascii_uppercase(),"agent":"plugin:local",
        "home":"local#absent","user":"other", "on":true,"future":[1,2]}])
    .to_string();
    fs::write(&logins, &original).unwrap();
    let [notice]: [_; 1] = published.take_sign_in().try_into().ok().unwrap();
    let result = published.note_sign_in(&root, Arc::new(SystemClock), &notice, || true);
    host.shutdown().await.unwrap();
    assert_eq!(result, Err(moepie_core::accounts::Error::Conflict));
    assert_eq!(fs::read_to_string(&logins).unwrap(), original);
    assert!(!root.join("logins.json.bak").exists());
}

#[tokio::test]
async fn home_is_exact_and_saved_order_and_limits_survive_real_publication() {
    let s = TestSandbox::new();
    let host = host(&s);
    let init = init(&s);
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
        (s.home(), Arc::new(SystemClock), Timestamp::now()),
        &mut providers,
        &mut live,
        None,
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

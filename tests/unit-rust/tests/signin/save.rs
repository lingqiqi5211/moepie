use super::*;
use moepie_core::{accounts::Store, gateway_settings::GatewayFile};
use reqwest::Url;
fn ticket(rt: &Runtime, choice: Option<Choice>) -> Ticket {
    Ticket::begin(
        rt.pin().accounts.clone().unwrap(),
        key("a"),
        revision(rt),
        choice,
    )
    .unwrap()
}
fn prepare(p: &mut ProviderSettings) {
    p.proxy = Some("http://127.0.0.1:12120".into());
    p.accounts.insert(
        "accountProxies".into(),
        to_raw_value(&json!({" TEST ":"direct","test · b":"http://127.0.0.1:12121"})).unwrap(),
    );
    p.accounts.insert(
        "unknown".into(),
        to_raw_value(&json!({"other":17})).unwrap(),
    );
}
#[test]
fn global_follows_reload_and_changes_only_final_seat() {
    let (h, rt) = setup(TWO, prepare);
    let previous = fs::read(h.path("v2/providers.json")).unwrap();
    let t = ticket(&rt, Some(Choice::Global));
    assert!(t.route().choice().is_none());
    let saved = t
        .commit(connection("alpha", "Test"), NOW, seat, || true)
        .unwrap();
    assert_eq!(saved.key, key("a"));
    assert_eq!(saved.warning, None);
    assert_eq!(fs::read(h.path("v2/providers.json.bak")).unwrap(), previous);
    assert_eq!(fs::read_to_string(h.path("logins.json.bak")).unwrap(), TWO);
    assert_eq!(rows(&h)[0]["auth"]["token"], "new");
    let f = GatewayFile::open(h.home()).unwrap();
    for port in [12122, 12123] {
        let proxy = format!("http://127.0.0.1:{port}");
        f.replace(
            &f.snapshot().revision(),
            GatewaySettings {
                proxy,
                ..Default::default()
            },
        )
        .unwrap();
        rt.reload().unwrap();
        let frame = rt.pin();
        let p = frame.generation.providers.get("pool").unwrap();
        let route = Route::choose(p, Some("Test"), None).unwrap();
        let url = Url::parse("https://192.0.2.2/token").unwrap();
        assert_eq!(
            frame
                .connections
                .clients
                .proxy(&url, route.choice(), &[])
                .unwrap()
                .unwrap()
                .port(),
            Some(port)
        );
        assert_eq!(
            p.accounts["accountProxySources"].get(),
            r#"{"test":"global"}"#
        );
        assert_eq!(p.accounts["unknown"].get(), r#"{"other":17}"#);
        assert_eq!(
            Route::choose(p, Some("Test · B"), None).unwrap().choice(),
            Some("http://127.0.0.1:12121")
        );
    }
    let t = ticket(&rt, Some(Choice::Direct));
    t.commit(connection("alpha", "Test"), NOW, seat, || true)
        .unwrap();
    rt.reload().unwrap();
    assert_eq!(ticket(&rt, None).route().choice(), Some("direct"));
    assert!(
        !rt.pin()
            .generation
            .providers
            .get("pool")
            .unwrap()
            .accounts
            .contains_key("accountProxySources")
    );
}
#[test]
fn choices_omit_inherit_copy_and_reject_ambiguous_data() {
    let (h, rt) = setup(TWO, prepare);
    let before = fs::read(h.path("v2/providers.json")).unwrap();
    assert_eq!(
        ticket(&rt, Some(Choice::Provider)).route().choice(),
        Some("http://127.0.0.1:12120")
    );
    assert_eq!(
        ticket(&rt, Some(Choice::Account("b".into())))
            .route()
            .choice(),
        Some("http://127.0.0.1:12121")
    );
    assert_eq!(ticket(&rt, None).route().choice(), Some("direct"));
    ticket(&rt, None)
        .commit(connection("alpha", "Test"), NOW, seat, || true)
        .unwrap();
    assert_eq!(fs::read(h.path("v2/providers.json")).unwrap(), before);
    assert_eq!(rows(&h)[0]["extra"], 42);
    let mut p = ProviderSettings::new("pool");
    for bad in [
        r#"{"test":"direct"," TEST ":"direct"}"#,
        r#"{"test":"direct","test":"direct"}"#,
        r#"{"test":false}"#,
        r#"{"test":"bad url"}"#,
    ] {
        p.accounts
            .insert("accountProxies".into(), serde_json::from_str(bad).unwrap());
        assert!(matches!(
            Route::choose(&p, Some("Test"), None),
            Err(Error::Proxy)
        ));
    }
    prepare(&mut p);
    p.accounts.insert(
        "accountProxySources".into(),
        to_raw_value(&json!({"test":"global"})).unwrap(),
    );
    assert!(matches!(
        Route::choose(&p, Some("Test"), None),
        Err(Error::Proxy)
    ));
    assert!(matches!(
        Route::choose(&p, None, Some(Choice::Custom("direct".into()))),
        Err(Error::Proxy)
    ));
    Route::choose(&p, None, Some(Choice::Provider))
        .unwrap()
        .apply(&mut p, "test")
        .unwrap();
    assert_eq!(
        Route::choose(&p, Some("test"), None).unwrap().choice(),
        p.proxy.as_deref()
    );
}
#[test]
fn other_workspace_added_by_final_name() {
    let (h, rt) = setup(TWO, prepare);
    let pick = "http://127.0.0.1:12222";
    let saved = ticket(&rt, Some(Choice::Custom(pick.into())))
        .commit(connection("gamma", "Test · C"), NOW, seat, || true)
        .unwrap();
    assert_ne!(saved.key, key("a"));
    assert_eq!(rows(&h).as_array().unwrap().len(), 3);
    rt.reload().unwrap();
    let frame = rt.pin();
    let p = frame.generation.providers.get("pool").unwrap();
    assert_eq!(
        Route::choose(p, Some("Test · C"), None).unwrap().choice(),
        Some(pick)
    );
    assert_eq!(
        Route::choose(p, Some("Test"), None).unwrap().choice(),
        Some("direct")
    );
    assert_eq!(
        Route::choose(p, Some("Test · B"), None).unwrap().choice(),
        Some("http://127.0.0.1:12121")
    );
}
#[test]
fn claims_and_conflicts_precede_every_write() {
    let (h, rt) = setup(TWO, prepare);
    for (identity, user) in [
        ("alpha", "Test · B"),
        ("beta", "Test · B"),
        ("gamma", "Test"),
    ] {
        assert!(matches!(
            ticket(&rt, Some(Choice::Global)).commit(
                connection(identity, user),
                NOW,
                seat,
                || panic!()
            ),
            Err(Error::Conflict)
        ));
    }
    let attempted = ticket(&rt, Some(Choice::Global));
    assert!(
        attempted
            .commit(connection("alpha", "Test"), NOW, seat, || false)
            .is_err()
    );
    assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), TWO);
    let t = ticket(&rt, Some(Choice::Global));
    let altered = TWO.replace("beta", "gamma");
    fs::write(h.path("logins.json"), &altered).unwrap();
    assert!(matches!(
        t.commit(connection("alpha", "Test"), NOW, seat, || panic!()),
        Err(Error::Conflict)
    ));
    assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), altered);
    let t = ticket(&rt, None);
    provider(&h)
        .update("pool", &revision(&rt), |p| {
            p.name = "changed".into();
            Ok(())
        })
        .unwrap();
    assert!(matches!(
        t.commit(connection("alpha", "Test"), NOW, seat, || panic!()),
        Err(Error::Revision)
    ));
    assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), altered);
}
#[test]
fn cli_reauthentication_cannot_take_a_siblings_normalized_name() {
    // Without a management target, a CLI reauthentication resolves the seat
    // after approval. Two distinct IDs can already share a legacy name.
    let original = TWO.replace("Test · B", " test ");
    let (h, rt) = setup(&original, prepare);
    let previous = fs::read(h.path("v2/providers.json")).unwrap();
    for identity in ["alpha", "beta"] {
        let t = Ticket::begin(
            rt.pin().accounts.clone().unwrap(),
            key(""),
            revision(&rt),
            Some(Choice::Global),
        )
        .unwrap();
        assert!(matches!(
            t.commit(connection(identity, "Test"), NOW, seat, || panic!(
                "claimed ambiguous name"
            )),
            Err(Error::Conflict)
        ));
        assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), original);
        assert_eq!(fs::read(h.path("v2/providers.json")).unwrap(), previous);
    }
}
#[test]
fn refuses_ambiguous_targets_and_untrusted_fields_before_claim() {
    let (h, rt) = setup(TWO, prepare);
    let start = |id: &str, choice| {
        Ticket::begin(
            rt.pin().accounts.clone().unwrap(),
            key(id),
            revision(&rt),
            choice,
        )
    };
    assert!(matches!(start("unknown", None), Err(Error::Conflict)));
    assert!(matches!(
        start("a", Some(Choice::Account("missing".into()))),
        Err(Error::Conflict)
    ));
    for (identity, user) in [("", "Test"), ("alpha", " "), ("alpha", "Test\n")] {
        assert!(matches!(
            ticket(&rt, None).commit(connection(identity, user), NOW, seat, || panic!()),
            Err(Error::Conflict)
        ));
    }
    let mut fake = connection("alpha", "Test");
    fake.fields.insert("id".into(), to_raw_value("a").unwrap());
    assert!(matches!(
        ticket(&rt, None).commit(fake, NOW, seat, || panic!()),
        Err(Error::Conflict)
    ));
    let mut p = ProviderSettings::new("pool");
    for url in [
        "",
        "http://bad host",
        "http://127.0.0.1\n",
        "http://",
        "ftp://bad",
        "host:80",
    ] {
        assert!(matches!(
            Route::choose(&p, None, Some(Choice::Custom(url.into()))),
            Err(Error::Proxy)
        ));
    }
    p.accounts.insert(
        "accountProxySources".into(),
        to_raw_value(&json!({"test":"other"})).unwrap(),
    );
    assert!(matches!(
        Route::choose(&p, Some("test"), None),
        Err(Error::Proxy)
    ));
    for text in [
        TWO.replace("Test · B", " test "),
        TWO.replace("\"extra\":42", "\"hidden\":\"yes\""),
    ] {
        fs::write(h.path("logins.json"), &text).unwrap();
        assert!(matches!(start("a", None), Err(Error::Conflict)));
        assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), text);
    }
}
#[test]
fn invalid_provider_edit_is_rejected_before_claim() {
    let (h, rt) = setup(TWO, prepare);
    let path = h.path("v2/providers.json");
    let mut file: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    file["providers"][0]["transport"] = json!({"insecureTLS":true});
    let before = serde_json::to_vec(&file).unwrap();
    fs::write(&path, &before).unwrap();
    rt.reload().unwrap();
    let backup = h.path("v2/providers.json.bak");
    let prior = fs::read(&backup).unwrap();
    let old = h.path("logins.json.bak");
    fs::write(&old, b"[]").unwrap();
    let mut claimed = false;
    let result =
        ticket(&rt, Some(Choice::Global)).commit(connection("alpha", "Test"), NOW, seat, || {
            claimed = true;
            true
        });
    assert!(!claimed);
    assert!(matches!(result, Err(Error::Revision)));
    assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), TWO);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read(&backup).unwrap(), prior);
    assert_eq!(fs::read(&old).unwrap(), b"[]");
    // Keeping the existing route does not attempt a provider edit.
    let saved = ticket(&rt, None)
        .commit(connection("alpha", "Test"), NOW, seat, || true)
        .unwrap();
    assert_eq!(saved.warning, None);
    assert_eq!(rows(&h)[0]["auth"]["token"], "new");
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(fs::read(backup).unwrap(), prior);
}
#[test]
fn failed_login_never_publishes_and_failed_proxy_returns_warning() {
    let (h, rt) = setup(TWO, prepare);
    let mut changes = rt.pin().accounts.as_ref().unwrap().subscribe();
    fs::create_dir(h.path("logins.json.bak")).unwrap();
    assert!(matches!(
        ticket(&rt, Some(Choice::Global)).commit(connection("alpha", "Test"), NOW, seat, || true),
        Err(Error::Storage)
    ));
    assert!(!changes.has_changed().unwrap());
    assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), TWO);
    fs::remove_dir(h.path("logins.json.bak")).unwrap();
    let backup = h.path("v2/providers.json.bak");
    if backup.is_file() {
        fs::remove_file(&backup).unwrap();
    }
    fs::create_dir(backup).unwrap();
    let receipt = ticket(&rt, Some(Choice::Global))
        .commit(connection("alpha", "Test"), NOW, seat, || true)
        .unwrap();
    assert_eq!(receipt.warning, Some(Warning::ProxyNotSaved));
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    assert_eq!(rows(&h)[0]["auth"]["token"], "new");
    assert_eq!(ticket(&rt, None).route().choice(), Some("direct"));
}

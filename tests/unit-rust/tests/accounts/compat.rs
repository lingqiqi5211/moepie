use super::*;
use moepie_core::{gateway_settings::Inputs, routes::Skip};
use moepie_gateway::live::Subscriptions;
use moepie_server::live::Runtime;

#[test]
fn gateway_modes_follow_the_agent_and_channel() {
    for (id, switch, default, override_mode, ready) in [
        ("codex", true, "switch", "switch", true),
        ("claude", true, "proxy", "acp", false),
        ("claude", false, "switch", "switch", true),
        ("antigravity", true, "switch", "acp", true),
        ("antigravity", false, "proxy", "direct", false),
        ("antigravity", true, "proxy", "", true),
        ("antigravity", true, "", "", false),
        ("copilot", true, "switch", "direct", true),
    ] {
        let home = TestSandbox::new();
        Inputs::initialize(home.home(), Default::default()).unwrap();
        let mut p = ProviderSettings::new(id);
        p.account_only = true;
        p.models = vec!["model".into()];
        p.accounts
            .insert("switchOnly".into(), to_raw_value(&switch).unwrap());
        p.accounts
            .insert("defaultMode".into(), to_raw_value(default).unwrap());
        p.accounts.insert(
            "accountModes".into(),
            to_raw_value(&json!({"north":override_mode})).unwrap(),
        );
        ProviderFile::open(&home.path("v2/providers.json"))
            .unwrap()
            .insert(p)
            .unwrap();
        let mut rows = json!([{"agent":id,"user":"North","on":true,"id":"a"}]);
        if id == "copilot" {
            rows[0]["auth"] = json!({"oauth_token":"synthetic"});
            rows.as_array_mut().unwrap().push(json!(
                {"agent":id,"user":"South","on":true,"id":"b"}
            ));
        }
        fs::write(home.path("logins.json"), rows.to_string()).unwrap();
        let frame = Runtime::open(home.home(), clock()).unwrap().pin();
        let channel = frame.generation.providers.get(id).unwrap();
        let view = frame
            .accounts
            .as_ref()
            .unwrap()
            .snapshot(&frame.generation.providers, NOW)
            .unwrap();
        assert_eq!(view.accounts[id].len(), 1, "{id} eligible logins");
        let row = &view.accounts[id][0];
        assert_eq!(row.login.key.id, "a");
        assert_eq!(Subscriptions::enabled(channel, row), ready);
        let expected = if !ready {
            Mode::Switch
        } else if id == "antigravity" && override_mode == "acp" {
            Mode::Acp
        } else {
            Mode::Proxy
        };
        assert_eq!(Subscriptions::effective_mode(channel, row), expected);
        let readings = Subscriptions::new(frame.accounts.as_ref().unwrap().clone())
            .read(&frame.generation, NOW)
            .unwrap();
        let result =
            planning::route_model(&frame.generation, &readings, "", &format!("{id}/model"));
        assert_eq!(
            result.is_ok(),
            ready,
            "{id} {switch} {default} {override_mode}"
        );
        if ready {
            assert_eq!(result.unwrap().order[0].row.key, format!("{id}@a"));
        } else {
            assert_eq!(result.err().unwrap().left[0].reason, Skip::Disabled);
        }
    }
}

#[test]
fn null_rows_and_fields_preserve_unknown_bytes_but_other_types_fail() {
    let (home, store) = fixture();
    let path = home.path("logins.json");
    let unknown = r#"{"agent":null,"user":null,"plan":null, "raw":[1e100, 2]}"#;
    let data = format!(
        r#"[null,{unknown},{{"agent":"pool","user":"North","id":"a","on":null,"opaque":[1e100, 2]}}]"#
    );
    fs::write(&path, data).unwrap();
    store.reload(NOW).unwrap();
    store.edit(set("a", Setting::On), NOW).unwrap();
    let after = fs::read_to_string(&path).unwrap();
    assert!(after.contains(unknown));
    assert_eq!(after.matches("[1e100, 2]").count(), 2);
    assert!(
        serde_json::from_str::<Vec<Value>>(&after)
            .unwrap()
            .contains(&Value::Null)
    );
    for bad in [
        "[]",
        "42",
        r#"{"on":1}"#,
        r#"{"id":5}"#,
        r#"{"order":"0"}"#,
        r#"{"seen":false}"#,
    ] {
        fs::write(&path, format!("[{bad}]")).unwrap();
        fs::write(home.path("logins.json.bak"), "bad").unwrap();
        assert_eq!(store.reload(NOW), Err(Error::InvalidData));
    }
}

#[test]
fn nullable_preferences_do_not_mask_wrong_types() {
    let (_home, store) = fixture();
    for (field, value) in [
        ("accountNames", json!(4)),
        ("accountModes", json!(false)),
        ("accountModels", json!([1])),
        ("accountWeights", json!("0")),
        ("accountCaps", json!(true)),
        ("accountWindowCaps", json!({"week":"0"})),
    ] {
        let mut p = provider();
        let map = if field.ends_with("Caps") {
            &mut p.billing
        } else {
            &mut p.accounts
        };
        let mut entry = json!({"north":null});
        if field == "accountWindowCaps" {
            entry["south"] = json!({"week":null,"day":47});
        }
        map.insert(field.into(), to_raw_value(&entry).unwrap());
        let ps = |p| {
            Arc::new(ProviderSet {
                version: 1,
                providers: vec![p],
            })
        };
        let view = store.snapshot(&ps(p.clone()), NOW).unwrap();
        assert!(view.accounts["pool"][0].enabled());
        if field == "accountWindowCaps" {
            assert_eq!(view.accounts["pool"][1].caps.windows["day"], 47);
        }
        let target = if field.ends_with("Caps") {
            &mut p.billing
        } else {
            &mut p.accounts
        };
        target.insert(field.into(), to_raw_value(&json!({"north":value})).unwrap());
        assert_eq!(store.snapshot(&ps(p), NOW).err(), Some(Error::InvalidData));
    }
}

#[test]
fn empty_user_does_not_supply_another_users_window_caps() {
    let (home, store) = fixture();
    let file = ProviderFile::create(&home.path("v2/providers.json")).unwrap();
    let mut p = provider();
    p.billing.insert(
        "accountWindowCaps".into(),
        to_raw_value(&json!({"":{"day":95}})).unwrap(),
    );
    file.insert(p).unwrap();
    store
        .edit(
            set(
                "a",
                Setting::WindowCap {
                    window: "week".into(),
                    percent: 60,
                },
            ),
            NOW,
        )
        .unwrap();
    let ps = file.reload().unwrap();
    let view = store.snapshot(&ps, NOW).unwrap();
    let caps = &view.accounts["pool"][0].caps.windows;
    assert_eq!(caps["week"], 60);
    assert!(!caps.contains_key("day"));
}

#[test]
fn unicode_id_conflicts_with_existing_and_new_records() {
    let (home, store) = fixture();
    let path = home.path("logins.json");
    let saved = store.saved("pool").unwrap();
    let records = [("É", "x"), ("é", "y")]
        .map(|(id, user)| to_raw_value(&json!({"agent":"pool","id":id,"user":user})).unwrap());
    let batch = records.each_ref().map(|record| Replacement {
        previous: None,
        record,
        state: None,
    });
    assert_eq!(saved.save(&batch, NOW), Err(Error::Conflict));
    saved.save(&batch[..1], NOW).unwrap();
    let before = fs::read(&path).unwrap();
    assert_eq!(saved.save(&batch[1..], NOW), Err(Error::Conflict));
    assert!(fs::read(&path).unwrap() == before);
}

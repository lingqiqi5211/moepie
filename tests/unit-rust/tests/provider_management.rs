use moepie_core::providers::{
    CredentialInput, Protocol, ProviderError, ProviderFile, ProviderInput, ProviderSettings,
    ProviderStore,
};
use moepie_unit_tests::TestSandbox;
use serde_json::Value;

fn time() -> jiff::Timestamp {
    "2026-01-01T00:00:00Z".parse().unwrap()
}

#[test]
fn f2_forms_and_credential_refs_follow_the_openapi_schema() {
    let api: Value =
        serde_json::from_str(include_str!("../../../docs/contracts/openapi.json")).unwrap();
    let schemas = &api["components"]["schemas"];
    let mut provider = ProviderSettings::new("one");
    let input = br#"{"name":"One","enabled":true,"models":["m"],"endpoints":{"gemini":"https://relay.invalid/v1beta"}}"#;
    provider
        .apply(ProviderInput::parse(input).unwrap())
        .unwrap();
    let bytes = br#"{"label":"Team","secret":"example-key"}"#;
    let id = provider
        .add_credential(CredentialInput::parse(bytes).unwrap())
        .unwrap();
    let view = serde_json::to_value(provider.view(time())).unwrap();
    let form = serde_json::to_value(provider.options_form()).unwrap();
    assert_eq!(form["revision"], view["revision"]);
    assert_eq!(form["values"], view["options"]);
    assert_eq!(form["schema"]["additionalProperties"], false);
    assert!(form["configuredSecrets"].as_array().unwrap().is_empty());
    assert!(!form.to_string().contains("example-key"));
    let fields = &form["schema"]["properties"];
    let order = form["schema"]["x-moepie-order"].as_array().unwrap();
    let unique = order
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(unique.len(), order.len());
    assert_eq!(order.len(), fields.as_object().unwrap().len());
    assert_eq!(order.len(), form["values"].as_object().unwrap().len());
    for field in unique {
        assert!(fields[field]["title"].is_string());
        assert!(!form["values"][field].is_null());
    }
    assert_eq!(fields["patienceSeconds"]["minimum"], -1);
    assert_eq!(fields["firstTokenSeconds"]["maximum"], 600);
    for (schema, object) in [
        ("SettingsForm", &form),
        ("FormSchema", &form["schema"]),
        ("Provider", &view),
        ("CredentialRef", &view["credentials"][0]),
        ("Endpoints", &view["endpoints"]),
        ("ProviderInput", &serde_json::from_slice(input).unwrap()),
        ("CredentialInput", &serde_json::from_slice(bytes).unwrap()),
    ] {
        let definition = &schemas[schema];
        assert!(definition.is_object());
        if let Some(required) = definition["required"].as_array() {
            for field in required {
                assert!(
                    object.get(field.as_str().unwrap()).is_some(),
                    "{schema} {field}"
                );
            }
        }
        for field in object.as_object().unwrap().keys() {
            assert!(
                definition["properties"].get(field).is_some(),
                "{schema} {field}"
            );
        }
    }
    assert!(view["accounts"].as_array().unwrap().is_empty());
    assert_eq!(view["credentials"][0]["id"], id);
    assert_eq!(view["credentials"][0]["label"], "Team");
    assert!(!view.to_string().contains("example-key"));
    for bad in [
        r#"{"secret":""}"#,
        r#"{"secret":null}"#,
        r#"{"secret":"example-key","example-key":0}"#,
        r#"[null,"example-key"]"#,
    ] {
        let error = CredentialInput::parse(bad.as_bytes()).err().unwrap();
        assert!(!format!("{error} {error:?}").contains("example-key"));
    }
    assert_eq!(
        ProviderInput::parse(br#"{"example-key":"data"}"#)
            .err()
            .unwrap()
            .kind(),
        &ProviderError::Invalid
    );
}

#[test]
fn ordering_uses_a_complete_permutation_without_enabling_a_stopped_key() {
    let home = TestSandbox::new();
    let path = home.path("p");
    let store = ProviderFile::create(&path).unwrap();
    let mut p = ProviderSettings::new("order");
    p.endpoints.chat = Some("https://example.invalid/v1".into());
    let a = p.add_key("first", Some("Personal".into())).unwrap();
    let b = p.add_key("paused", None).unwrap();
    let c = p.add_key("third", Some("Extra".into())).unwrap();
    let d = p.add_key("fourth", None).unwrap();
    p.key_mut(&c).unwrap().protocol = Some(Protocol::Anthropic);
    p.set_key_enabled(&b, false, time()).unwrap();
    p.routing = serde_json::from_str(r#"{"mode":"rotate"}"#).unwrap();
    let original = store.insert(p).unwrap().providers[0].revision();
    store
        .update("order", &original, |p| p.set_key_order(&[&c, &d, &b, &a]))
        .unwrap();
    let ordered = store.reload().unwrap();
    let p = &ordered.providers[0];
    assert_eq!(
        p.enabled_keys(time())
            .map(|k| k.secret())
            .collect::<Vec<_>>(),
        ["third", "fourth", "first"]
    );
    assert_eq!(p.keys[0].label.as_deref(), Some("Extra"));
    assert_eq!(p.keys[0].protocol, Some(Protocol::Anthropic));
    assert_eq!(p.routing["mode"].get(), r#""rotate""#);
    assert!(!p.keys[2].enabled);
    let bytes = std::fs::read(&path).unwrap();
    let revision = p.revision();
    let bad: &[&[&str]] = &[
        &[],
        &[&c],
        &[&a, &b, &c],
        &[&a, &a, &b, &d],
        &[&b, &a, &c, &d],
        &[&a, &c, &d, "unknown"],
        &[&a, &b, &c, &d, &a],
    ];
    for ids in bad {
        assert_eq!(
            store
                .update("order", &revision, |p| p.set_key_order(ids))
                .err(),
            Some(ProviderError::Key)
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
    let next = store.update("order", &revision, |p| p.use_key(&b)).unwrap();
    let p = &next.providers[0];
    assert!(p.keys[0].enabled);
    assert_eq!(p.keys[0].id, b);
    assert_eq!(p.enabled_keys(time()).count(), 4);
}

#[test]
fn fallback_credentials_and_decision_urls_obey_preset_data_and_overrides() {
    let mut zen = ProviderSettings::from_preset("opencode-zen", None).unwrap();
    assert_eq!(zen.anonymous_fallback(), Some("public"));
    assert!(zen.ready(time()));
    zen.add_key("own", None).unwrap();
    assert!(zen.anonymous_fallback().is_none());
    zen.add_key("", None).unwrap();
    assert_eq!(zen.keys[0].secret(), "own");
    assert_eq!(zen.keys[1].secret(), "public");
    assert!(zen.add_key(" ", None).is_err());
    let mut kilo = ProviderSettings::from_preset("kilo", None).unwrap();
    assert!(kilo.add_key("", None).is_err());
    assert!(kilo.anonymous_fallback().is_none());
    let mut local = ProviderSettings::from_preset("llamacpp", None).unwrap();
    local.endpoints.chat = Some("http://127.0.0.1:12345/v1".into());
    local.decide = None;
    assert_eq!(local.decision_base(), local.endpoints.chat.as_deref());
    local.decide = Some("http://127.0.0.1:12345/custom".into());
    assert_eq!(local.decision_base(), local.decide.as_deref());
    let mut router = ProviderSettings::from_preset("openrouter", None).unwrap();
    let expected = router.decide.take();
    assert_eq!(router.decision_base(), expected.as_deref());
    router.preset = None;
    assert!(router.decision_base().is_none());
}

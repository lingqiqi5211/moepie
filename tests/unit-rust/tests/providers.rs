use std::fs;

use moepie_core::providers::{ConfigError, GatewayConfig, Provider, ProviderSettings};
use moepie_server::local_addr;
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json};

fn provider() -> Value {
    json!({"id":"a", "chat":"https://example.invalid/tenant/v1/", "key":"secret-test", "models":["m", "owner/m"]})
}

fn parse(providers: Value) -> Result<GatewayConfig, ConfigError> {
    let bytes = serde_json::to_vec(&json!({"providers":providers})).unwrap();
    GatewayConfig::parse(&bytes)
}

#[test]
fn selects_qualified_models_before_bare_names_and_keeps_configuration_order() {
    let mut b = provider();
    b["id"] = "owner".into();
    b["chat"] = "http://[::1]:4321/v1".into();
    b["key"] = "".into();
    let frame = moepie_gateway::live::Frame::explicit(parse(json!([provider(), b])).unwrap());
    let cat = &frame.generation.catalog;
    let selected = |id: &str| {
        let p = frame.generation.providers.get(id).unwrap();
        Provider::selected(p, p.keys.first(), None).unwrap()
    };
    assert_eq!(
        cat.models().iter().map(|m| &*m.id).collect::<Vec<_>>(),
        ["a/m", "a/owner/m", "owner/m", "owner/owner/m"]
    );
    assert!(cat.lookup("m").is_none());
    let a = cat.resolve("m").unwrap();
    assert_eq!(a.id, "a/m");
    assert_eq!(
        selected(&a.provider).chat.as_ref().unwrap().as_str(),
        "https://example.invalid/tenant/v1/chat/completions"
    );
    assert_eq!(selected(&a.provider).key(), Some("secret-test"));
    let owner = cat.resolve("owner/m").unwrap();
    assert_eq!(owner.provider, "owner");
    assert_eq!(selected(&owner.provider).key(), None);
    assert_eq!(
        selected(&owner.provider).chat.as_ref().unwrap().as_str(),
        "http://[::1]:4321/v1/chat/completions"
    );
    assert_eq!(cat.resolve("a/owner/m").unwrap().upstream, "owner/m");
    assert!(cat.resolve("missing/m").is_none());
}

#[test]
fn both_endpoints_are_validated_even_when_one_is_unused() {
    let mut p = provider();
    p["responses"] = json!("https://example.invalid/base/v1/");
    let both = parse(json!([p])).unwrap();
    let settings = both.providers.get("a").unwrap();
    let provider = Provider::selected(settings, settings.keys.first(), None).unwrap();
    assert!(provider.chat.is_some());
    assert_eq!(
        provider.responses.as_ref().unwrap().path(),
        "/base/v1/responses"
    );
    p["responses"] = json!("http://outside.invalid/v1");
    assert!(matches!(parse(json!([p])), Err(ConfigError::Endpoint(1))));
    p.as_object_mut().unwrap().remove("responses");
    p.as_object_mut().unwrap().remove("chat");
    assert!(matches!(parse(json!([p])), Err(ConfigError::Endpoint(1))));
}

#[test]
fn saved_providers_reach_plain_http_servers_that_a_fixed_catalog_refuses() {
    for base in [
        "http://192.168.1.20:11434/v1",
        "http://100.100.2.3:3425/v1",
        "http://[fd00::5]:8000/v1",
        "http://nas.local:1234/v1",
        "http://nas:1234/v1",
        "http://relay.invalid/v1",
    ] {
        let mut p = provider();
        p["chat"] = json!(base);
        assert!(
            matches!(parse(json!([p])), Err(ConfigError::Endpoint(1))),
            "{base}"
        );
        let mut saved = ProviderSettings::new("lan");
        saved.endpoints.chat = Some(base.into());
        saved.endpoints.responses = Some("https://example.invalid/v1".into());
        let selected = Provider::selected(&saved, None, None).expect(base);
        assert_eq!(
            selected.chat.unwrap().as_str(),
            format!("{base}/chat/completions")
        );
        assert!(selected.responses.is_some());
    }
    for base in ["ftp://192.168.1.20/v1", "http://user:pw@192.168.1.20/v1"] {
        let mut saved = ProviderSettings::new("lan");
        saved.endpoints.chat = Some(base.into());
        assert!(Provider::selected(&saved, None, None).is_none(), "{base}");
    }
}

#[test]
fn rejects_ambiguous_or_malformed_catalogs_and_keeps_secrets_out_of_diagnostics() {
    assert!(matches!(
        parse(json!([provider(), provider()])),
        Err(ConfigError::Id(2))
    ));
    for (field, value) in [
        ("id", json!("bad/path")),
        ("id", json!(" ")),
        ("models", json!(["m", "m"])),
        ("models", json!(["x/../m"])),
        ("models", json!(["x//m"])),
        ("key", json!("secret-test\r\nfoo")),
        ("secret-test", json!(true)),
        ("key", json!(["secret-test"])),
        ("chat", json!("http://example.invalid/v1")),
        ("chat", json!("http://sub.localhost/v1")),
        ("chat", json!("https://a:secret-test@example.invalid/v1")),
        (
            "chat",
            json!("https://example.invalid/v1?token=secret-test"),
        ),
        ("chat", json!("https://example.invalid/v1#secret-test")),
        ("chat", json!("file:///secret-test")),
    ] {
        let mut p = provider();
        p[field] = value;
        let error = parse(json!([p])).err().expect("invalid config accepted");
        assert!(!format!("{error} {error:?}").contains("secret-test"));
    }
}

#[test]
fn explicit_config_is_read_only_and_never_defaults_on_failure() {
    let home = TestSandbox::new();
    let path = home.path("catalog.json");
    assert!(matches!(GatewayConfig::load(&path), Err(ConfigError::Read)));
    assert!(!path.exists());
    fs::write(&path, "{broken").unwrap();
    assert!(matches!(
        GatewayConfig::load(&path),
        Err(ConfigError::Syntax { .. })
    ));
    assert_eq!(fs::read(&path).unwrap(), b"{broken");
    fs::write(&path, r#"{"providers":[]}"#).unwrap();
    assert!(
        GatewayConfig::load(&path)
            .unwrap()
            .providers
            .providers
            .is_empty()
    );
    fs::write(&path, "\u{feff}{\"providers\":[]}").unwrap();
    assert!(
        GatewayConfig::load(&path)
            .unwrap()
            .providers
            .providers
            .is_empty()
    );
}

#[test]
fn only_loopback_sockets_are_accepted() {
    for addr in ["127.0.0.1:3425", "127.0.0.2:0", "[::1]:1234"] {
        assert!(local_addr(addr).is_ok(), "{addr}");
    }
    for addr in [
        "",
        "0.0.0.0:3425",
        "[::]:3425",
        "192.0.2.10:3425",
        "example.invalid:1234",
        "127.0.0.1:65536",
    ] {
        assert!(local_addr(addr).is_err(), "{addr}");
    }
}

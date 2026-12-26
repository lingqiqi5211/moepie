use std::{fs, sync::Arc};

use moepie_core::providers::{
    ProviderError as Error, ProviderFile, ProviderSet, ProviderSettings, ProviderStore,
};
use moepie_unit_tests::TestSandbox;

#[test]
fn newer_versions_block_every_write_without_backup_or_publication() {
    let home = TestSandbox::new();
    let path = home.path("providers.json");
    let file = ProviderFile::create(&path).unwrap();
    let mut p = ProviderSettings::new("one");
    p.endpoints.chat = Some("https://example.invalid/v1".into());
    let good = file.insert(p).unwrap();
    let revision = good.providers[0].revision();
    let backup = fs::read(home.path("providers.json.bak")).unwrap();
    let original = fs::read(&path).unwrap();
    for future in [
        r#"{"version":2,"providers":[]}"#,
        r#"{"newField":true,"providers":{"secret":"example-new"},"version":3}"#,
        "\u{feff}{\"version\":4294967296,\"records\":[]}",
    ] {
        fs::write(&path, future).unwrap();
        let previous = fs::metadata(&path).unwrap().modified().unwrap();
        for error in [
            ProviderSet::parse(future.as_bytes()).err(),
            ProviderFile::create(&path).err(),
            ProviderFile::open(&path).err(),
            file.reload().err(),
            file.insert(ProviderSettings::new("other")).err(),
            file.update("one", &revision, |_| panic!("edit must not run"))
                .err(),
            file.delete("one", &revision).err(),
        ] {
            let error = error.unwrap();
            assert_eq!(error, Error::NewerVersion);
            assert!(error.to_string().contains("written by a newer version"));
            assert!(!format!("{error:?} {error}").contains("example-new"));
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), future);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), previous);
        assert_eq!(fs::read(home.path("providers.json.bak")).unwrap(), backup);
        assert!(!home.path("providers.json.bad-1").exists());
        assert!(Arc::ptr_eq(&good, &file.snapshot()));
    }
    fs::write(&path, original).unwrap();
    assert_eq!(file.reload().unwrap().providers[0].revision(), revision);
}

fn invalid_provider_fields() -> Vec<(&'static str, serde_json::Value, &'static str)> {
    use serde_json::json;
    vec![
        ("keys/0/enabeld", json!("privateValue"), "keys[0].enabeld"),
        ("keys/0/secret", json!(true), "keys[0].secret"),
        ("keys/0/weight", json!(1001), "keys[0].weight"),
        ("keys/0/protocol", json!("privateValue"), "keys[0].protocol"),
        (
            "keys/0/proxy",
            json!("file:///privateValue"),
            "keys[0].proxy",
        ),
        (
            "keys/0/models",
            json!(["ok", "privateValue/.."]),
            "keys[0].models[1]",
        ),
        ("keys/0/offUntil", json!("privateValue"), "keys[0].offUntil"),
        (
            "endpoints/chat",
            json!("https://privateValue@example.invalid"),
            "endpoints.chat",
        ),
        (
            "endpoints/messgaes",
            json!("privateValue"),
            "endpoints.messgaes",
        ),
        ("models", json!(["m", "m"]), "models[1]"),
        (
            "options",
            json!({"patienceSeconds":241}),
            "options.patienceSeconds",
        ),
        (
            "options",
            json!({"firstTokenSeconds":601}),
            "options.firstTokenSeconds",
        ),
        (
            "options",
            json!({"passUserAgent":"privateValue"}),
            "options.passUserAgent",
        ),
        ("id", json!("b"), "id"),
        ("headers", json!({"privateValue":"bad\r\n"}), "headers[0]"),
        (
            "extraBody",
            json!({"!input":"privateValue"}),
            "extraBody[0]",
        ),
        ("authHeader", json!("privateValue"), "authHeader"),
        ("baseAPI", json!("privateValue"), "baseAPI"),
    ]
}

#[test]
fn diagnostics_locate_structural_and_semantic_errors_without_quoting_input() {
    use moepie_core::providers::{CredentialInput, ProviderInput};
    use serde_json::{Value, json};

    let home = TestSandbox::new();
    let path = home.path("p");
    let file = ProviderFile::create(&path).unwrap();
    let live = file.snapshot();
    let provider = |id| {
        json!({"id":id,"name":"Personal","models":[],"enabled":true,
        "endpoints":{"chat":"https://example.invalid/v1"}})
    };
    let mut base = json!({"version":1,"providers":[provider("a"),provider("b"),provider("c")]});
    base["providers"][2]["keys"] = json!([{"id":"k1","secret":"privateValue","enabled":true}]);
    for (field, value, expected) in invalid_provider_fields() {
        let mut data = base.clone();
        let mut dest = &mut data["providers"][2];
        for part in field.split('/') {
            dest = match part.parse::<usize>() {
                Ok(index) => &mut dest[index],
                Err(_) => &mut dest[part],
            };
        }
        *dest = value;
        let bytes = serde_json::to_vec(&data).unwrap();
        fs::write(&path, &bytes).unwrap();
        let err = file.reload().err().unwrap();
        let expected = format!("providers[2].{expected}");
        assert_eq!(err.field(), Some(expected.as_str()), "{field}");
        assert!(err.to_string().contains(&expected));
        assert!(!format!("{err} {err:?}").contains("privateValue"));
        assert!(Arc::ptr_eq(&live, &file.snapshot()));
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    let key = &mut base["providers"][2]["keys"][0];
    key.as_object_mut().unwrap().remove("enabled");
    let err = ProviderSet::parse(&serde_json::to_vec(&base).unwrap())
        .err()
        .unwrap();
    assert_eq!(err.field(), Some("providers[2].keys[0].enabled"));
    base["providers"][2]["keys"] = Value::Array(Vec::new());
    base["providers"][2]["headers"] = json!({"privateValue":2});
    let err = ProviderSet::parse(&serde_json::to_vec(&base).unwrap())
        .err()
        .unwrap();
    assert!(err.to_string().contains("providers[2].headers line"));
    assert!(!format!("{err} {err:?}").contains("privateValue"));
    let err = CredentialInput::parse(br#"{"label":"privateValue","secret":""}"#)
        .err()
        .unwrap();
    assert_eq!(err.field(), Some("secret"));
    let err = ProviderInput::parse(br#"{"options":{"enabeld":"privateValue"}}"#)
        .err()
        .unwrap();
    assert_eq!(err.field(), Some("options.enabeld"));
    let err = ProviderSet::parse(br#"{"version":1,"providers":[]}{}"#)
        .err()
        .unwrap();
    assert!(err.to_string().contains("line 1, column"));
}

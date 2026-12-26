use super::*;
use moepie_core::catalog::Discovery;

#[test]
fn preset_switch_moves_docs_catalog_and_key_page_together() {
    let s = fixture();
    let mut p = ProviderSettings::from_preset("tencent-cloud", Some("plan")).unwrap();
    p.add_key("synthetic-plan", None).unwrap();
    providers(&s).insert(p).unwrap();
    for region in ["cn", "intl", "plan"] {
        invoke(&s, &format!("provider set tencent-cloud region={region}"));
        let expected = ProviderSettings::from_preset("tencent-cloud", Some(region)).unwrap();
        let actual = providers(&s).snapshot();
        let p = &actual.providers[0];
        assert_eq!(
            Discovery::read(p).unwrap().catalog,
            Discovery::read(&expected).unwrap().catalog
        );
        for key in ["website", "keysUrl"] {
            assert_eq!(p.display[key].get(), expected.display[key].get());
        }
    }
    invoke(&s, "provider set tencent-cloud catalog=my-catalog plan=cn");
    let stored = providers(&s).snapshot();
    assert_eq!(
        Discovery::read(&stored.providers[0]).unwrap().catalog,
        "my-catalog"
    );
}

#[test]
fn native_compaction_requires_a_responses_endpoint_or_supported_account() {
    let s = fixture();
    for id in ["claude", "codex", "copilot"] {
        let mut p = ProviderSettings::new(id);
        p.account_only = true;
        providers(&s).insert(p).unwrap();
        let result = run(s.home(), &["provider", "set", id, "compaction=native"]);
        assert_eq!(result.is_ok(), id != "claude", "{id} {result:?}");
    }
}

#[test]
fn remote_compaction_uses_the_completed_endpoints() {
    let s = fixture();
    let mut p = ProviderSettings::from_preset("remote-magpie", None).unwrap();
    p.endpoints.chat = Some("https://relay.invalid/v1".into());
    p.add_key("synthetic-remote", None).unwrap();
    providers(&s).insert(p).unwrap();
    invoke(
        &s,
        "provider set remote-magpie responses= compaction=native",
    );
    let stored = providers(&s).snapshot();
    assert!(stored.providers[0].endpoints.responses.is_some());
    assert!(stored.providers[0].options.native_compaction);
}

#[test]
fn duration_units_only_follow_numbers() {
    let s = fixture();
    seed(&s);
    let path = s.path("v2/providers.json");
    let before = fs::read(&path).unwrap();
    for (verb, bad) in [
        ("first-token", "offs"),
        ("first-token", "-s"),
        ("quota-rest", "offd"),
        ("quota-rest", "-d"),
    ] {
        assert!(
            run(s.home(), &["provider", verb, "relay", bad]).is_err(),
            "{bad}"
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    assert!(
        run(s.home(), &["provider", "first-token", "relay", " 30S "])
            .unwrap()
            .contains("30s")
    );
    assert!(invoke(&s, "provider first-token relay off").contains(" 0s"));
}

use super::*;
use moepie_core::catalog::Discovery;

#[test]
fn changing_region_keeps_the_custom_gemini_endpoint() {
    let s = fixture();
    let mut p = ProviderSettings::from_preset("siliconflow", Some("cn")).unwrap();
    p.add_key("synthetic-region", None).unwrap();
    providers(&s).insert(p).unwrap();
    invoke(
        &s,
        "provider set siliconflow gemini=https://gemini.invalid/v1 region=intl",
    );
    for region in ["intl", "cn"] {
        let stored = providers(&s).snapshot();
        assert_eq!(
            stored.providers[0].endpoints.gemini.as_deref(),
            Some("https://gemini.invalid/v1")
        );
        if region == "intl" {
            invoke(&s, "provider set siliconflow region=cn");
        }
    }
}

#[test]
fn only_builtin_links_revert_when_the_destination_has_no_links() {
    let s = fixture();
    let mut p = ProviderSettings::from_preset("siliconflow", Some("cn")).unwrap();
    p.add_key("synthetic-region", None).unwrap();
    providers(&s).insert(p).unwrap();
    let custom = "provider set siliconflow website=https://docs.invalid/custom keys=https://keys.invalid/custom";
    invoke(&s, custom);
    for region in ["intl", "cn"] {
        invoke(&s, &format!("provider set siliconflow region={region}"));
        let expected = ProviderSettings::from_preset("siliconflow", Some(region)).unwrap();
        let stored = providers(&s).snapshot();
        for key in ["website", "keysUrl"] {
            assert_eq!(
                stored.providers[0].display[key].get(),
                expected.display[key].get()
            );
        }
    }
    invoke(&s, "provider set siliconflow region=intl");
    invoke(&s, custom);
    let before = providers(&s).snapshot();
    invoke(&s, "provider set siliconflow region=cn");
    let after = providers(&s).snapshot();
    for key in ["website", "keysUrl"] {
        assert_eq!(
            after.providers[0].display[key].get(),
            before.providers[0].display[key].get()
        );
    }
}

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

#[test]
fn disabled_provider_reports_the_configured_interval() {
    let s = fixture();
    seed(&s);
    invoke(&s, "provider off relay");
    assert!(invoke(&s, "provider refresh-every relay 6h").ends_with(" 6h\n"));
    assert!(invoke(&s, "provider refresh-every relay").ends_with(" 6h\n"));
    assert!(!providers(&s).snapshot().providers[0].enabled);
}

#[test]
fn skipped_empty_budget_does_not_shift_active_periods() {
    let s = fixture();
    seed(&s);
    let store = providers(&s);
    let rev = store.snapshot().providers[0].revision();
    store
        .update("relay", &rev, |p| {
            p.billing.insert(
                "budgets".into(),
                serde_json::value::to_raw_value(
                    &serde_json::json!([{"period":"day","usd":0},{"period":"week","usd":8}]),
                )
                .unwrap(),
            );
            Ok(())
        })
        .unwrap();
    let text = invoke(&s, "provider budget relay");
    assert!(text.contains("$8.00 this week · $8.00 left"), "{text}");
}

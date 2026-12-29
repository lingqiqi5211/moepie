use moepie_core::accounts::copilot::{Host, plan_label};

#[path = "copilot/runtime.rs"]
mod runtime;

#[test]
fn github_and_enterprise_hosts_are_canonical() {
    for input in ["", "github.com", "HTTPS://WWW.GITHUB.COM/"] {
        assert_eq!(Host::parse(input).unwrap().as_str(), "");
    }
    let enterprise = Host::parse(" http://Acme.ghe.com/ ").unwrap();
    assert_eq!(enterprise.as_str(), "acme.ghe.com");
    assert_eq!(
        enterprise.login("device/code").as_str(),
        "https://acme.ghe.com/login/device/code"
    );
    assert_eq!(
        enterprise.github("user").as_str(),
        "https://api.acme.ghe.com/user"
    );
    for input in [
        "api.acme.ghe.com",
        "-acme.ghe.com",
        "acme.ghe.com.",
        "https://acme.ghe.com:443",
        "https://user@acme.ghe.com",
        "https://acme.ghe.com/?s=fake",
        "https://acme.ghe.com/other",
        "https://github.com.evil.example",
    ] {
        assert!(Host::parse(input).is_err(), "{input}");
    }
}

#[test]
fn session_endpoints_are_bound_to_the_account_site() {
    let github = Host::parse("").unwrap();
    let enterprise = Host::parse("acme.ghe.com").unwrap();
    for input in [
        "https://api.githubcopilot.com",
        "https://api.individual.githubcopilot.com",
        "https://api.business.githubcopilot.com",
        "https://api.enterprise.githubcopilot.com",
        "https://api.eu.business.githubcopilot.com",
    ] {
        assert!(github.session_api(input).is_ok(), "{input}");
        assert!(enterprise.session_api(input).is_err(), "{input}");
    }
    for input in [
        "https://copilot-api.acme.ghe.com",
        "https://copilot-api.eu.acme.ghe.com",
    ] {
        assert!(enterprise.session_api(input).is_ok(), "{input}");
        assert!(github.session_api(input).is_err(), "{input}");
    }
    for input in [
        "https://copilot-api.other.ghe.com",
        "https://copilot-api.acme.ghe.com.evil.example",
        "https://copilot-api.other.ghe.com.acme.ghe.com",
        "https://copilot-api.acme.ghe.com:8443",
        "https://dummy@copilot-api.acme.ghe.com",
        "http://copilot-api.acme.ghe.com",
        "https://copilot-api.acme.ghe.com/?token=fake",
    ] {
        assert!(enterprise.session_api(input).is_err(), "{input}");
    }
    assert_eq!(
        enterprise.session_api("").unwrap().host_str(),
        Some("copilot-api.acme.ghe.com")
    );
}

#[test]
fn entitlement_names_follow_legacy_rules() {
    assert_eq!(
        plan_label("individual", "free_educational_quota"),
        "Education"
    );
    assert_eq!(plan_label("individual_pro", ""), "Pro+");
    assert_eq!(plan_label("individual_max", ""), "Max");
    assert_eq!(plan_label("enterprise", ""), "Enterprise");
}

#[test]
fn reported_quota_distinguishes_free_chat_pooled_limits_and_unknown() {
    use moepie_gateway::copilot::Entitlement;
    use serde_json::json;

    let cases = [
        (
            json!({"copilot_plan":"free","token_based_billing":true,"quota_snapshots":{
                "chat":{"entitlement":"200","percent_remaining":98.7,"has_quota":false},
                "completions":{"entitlement":"4000","percent_remaining":100,"has_quota":false},
                "premium_interactions":{"entitlement":"0","percent_remaining":0,"has_quota":false}
            }}),
            vec![("Chat requests", 1.3, false), ("Completions", 0., true)],
        ),
        (
            json!({"copilot_plan":"enterprise","quota_snapshots":{
                "premium_interactions":{"unlimited":true,"has_quota":false,"overage_permitted":true}
            }}),
            vec![("Premium requests", 100., false)],
        ),
        (
            json!({"copilot_plan":"business","quota_snapshots":{
                "premium_interactions":{"entitlement":"unknown"}
            }}),
            vec![],
        ),
    ];
    for (value, expected) in cases {
        let entitlement: Entitlement = serde_json::from_value(value).unwrap();
        let windows = entitlement.windows();
        assert_eq!(windows.len(), expected.len());
        for (window, (name, used, aside)) in windows.iter().zip(expected) {
            assert_eq!(window.limit.name, name);
            assert!((window.limit.used - used).abs() < 0.001);
            assert_eq!(window.aside, aside);
        }
    }
}

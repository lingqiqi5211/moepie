use super::*;
use moepie_core::{
    catalog::{Discovery, Preferences},
    gateway_settings::GatewayFile,
};

fn preferences(s: &TestSandbox) -> Preferences {
    GatewayFile::open(s.home())
        .unwrap()
        .snapshot()
        .settings
        .preferences
        .clone()
}
fn contexts(s: &TestSandbox) -> std::collections::BTreeMap<String, u32> {
    Discovery::read(providers(s).snapshot().get("relay").unwrap())
        .unwrap()
        .contexts
}
fn reject(s: &TestSandbox, words: &str) -> String {
    let snapshot = || {
        ["v2/gateway.json", "v2/providers.json", "settings.json"].map(|p| fs::read(s.path(p)).ok())
    };
    let before = snapshot();
    let e = run(s.home(), &words.split_whitespace().collect::<Vec<_>>()).unwrap_err();
    assert_eq!(snapshot(), before, "{words}");
    e.to_string()
}
#[test]
fn invalid_rates_never_change_a_saved_price() {
    let s = fixture();
    seed(&s);
    invoke(&s, "model price relay/a 1,2,3,4");
    for value in ["NaN", "inf", "-inf", "-1"] {
        let error = reject(&s, &format!("model price relay/a 1,2,3,4,{value}"));
        assert!(error.contains("Invalid management arguments"), "{error}");
        reject(
            &s,
            &format!("model price relay/a 1,2,3,4 --tier 1k {value},2,3,4"),
        );
    }
}
#[test]
fn spec_stages_every_field_before_either_store_is_opened_for_writing() {
    let s = fixture();
    seed(&s);
    for command in [
        "model spec relay/a --context 42k --output 2k --vision unknown",
        "model spec relay/a --ctx=42k --output=2k --reasoning high-low",
        "model spec relay/a --ctx=42k --vision on --reasoning invalid",
        "model spec relay/absent --ctx 10 --output 9",
        "model spec relay/* --output 10 --vision on",
        "model spec relay/a --window 0",
        "model spec relay/a --reset",
        "model spec relay/a --vision on --reset",
        "model ctx relay/a -10",
        "model efforts relay/a invalid",
        "model rename relay/missing Test",
    ] {
        reject(&s, command);
    }
    let result = invoke(
        &s,
        "model specs-of magpie/relay/a --window=128k --max-output 8k --multimodal yes --levels low-high",
    );
    assert!(
        result.contains("128000") && result.contains("8000"),
        "{result}"
    );
    assert!(
        result.contains("vision on") && result.contains("reasoning low,medium,high"),
        "{result}"
    );
    assert_eq!(contexts(&s)["a"], 128000);
    let p = preferences(&s);
    assert_eq!(p.model_outputs["relay/a"], 8000);
    assert!(p.model_images["relay/a"]);
    assert_eq!(p.model_efforts["relay/a"], ["low", "medium", "high"]);
    assert!(invoke(&s, "model specs").contains("relay/a\tcontext 128000"));
    assert!(invoke(&s, "model specs").contains("relay/a\tvision on"));
    invoke(&s, "model effort relay/a low high");
    invoke(&s, "model effort relay/a medium");
    assert_eq!(preferences(&s).model_efforts["relay/a"], ["medium"]);
    assert!(invoke(&s, "model effort relay/a off").contains("reasoning off"));
    assert!(invoke(&s, "model names").contains("relay/a\treasoning off"));
    assert!(preferences(&s).model_reasonless["relay/a"]);
    invoke(
        &s,
        "model spec relay/a --images auto --effort auto --output auto",
    );
    let p = preferences(&s);
    assert!(
        p.model_outputs.is_empty()
            && p.model_images.is_empty()
            && p.model_reasonless.is_empty()
            && p.model_efforts.is_empty()
    );
    invoke(&s, "model spec relay/a -r");
    assert!(contexts(&s).is_empty());
    invoke(&s, "model ctx relay/* 1m");
    invoke(&s, "model max-output relay/* 5k");
    assert_eq!(contexts(&s)["*"], 1000000);
    assert_eq!(preferences(&s).model_outputs["relay/*"], 5000);
}
#[test]
fn spec_reports_the_committed_fields_if_provider_backup_fails() {
    let s = fixture();
    seed(&s);
    let backup = s.path("v2/providers.json.bak");
    fs::remove_file(&backup).unwrap();
    fs::create_dir(&backup).unwrap();
    let error = run(
        s.home(),
        &[
            "model",
            "spec",
            "relay/a",
            "--context=99k",
            "--output=4k",
            "--vision=off",
            "--reasoning=off",
        ],
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("Saved output, vision, reasoning")
            && error.contains("Could not save context"),
        "{error}"
    );
    assert!(contexts(&s).is_empty());
    let p = preferences(&s);
    assert_eq!(p.model_outputs["relay/a"], 4000);
    assert!(!p.model_images["relay/a"]);
    assert!(p.model_reasonless["relay/a"]);
}
#[test]
fn list_names_wires_disabled_and_saved_agent_restrictions() {
    let s = fixture();
    seed(&s);
    assert!(invoke(&s, "models").contains("relay/a"));
    assert!(invoke(&s, "model names").contains("No model overrides"));
    invoke(&s, "model rename relay/a Short Name");
    assert!(invoke(&s, "model ls").contains("relay/a\tShort Name"));
    invoke(&s, "model upstream relay/* prefix-*");
    invoke(&s, "model wire relay/b vendor/model");
    assert_eq!(
        invoke(&s, "model wire relay/a"),
        "relay/a · upstream prefix-a\n"
    );
    assert!(invoke(&s, "model wires").contains("vendor/model"));
    invoke(&s, "model wire relay/b --reset");
    assert_eq!(preferences(&s).upstream("relay", "b"), "prefix-b");
    invoke(&s, "model disable relay/a RELAY/A *-test");
    assert_eq!(preferences(&s).disabled_models, ["relay/a", "*-test"]);
    invoke(&s, "model enable RELAY/A");
    assert_eq!(preferences(&s).disabled_models, ["*-test"]);
    for mode in ["id", "first", "off", "own", "on"] {
        invoke(&s, &format!("model suffix {mode}"));
        assert_eq!(preferences(&s).suffix(), mode);
    }
    assert!(invoke(&s, "visible").contains("every agent"));
    assert!(invoke(&s, "model names").contains("relay/a\tShort Name"));
    assert!(invoke(&s, "model compact").contains("272000"));
    assert!(invoke(&s, "model compact 272k").contains("272000"));
    assert_eq!(preferences(&s).compact_at, 0);
    assert!(invoke(&s, "model compact 500k").contains("500000"));
    assert!(invoke(&s, "model full-context full").contains("full context"));
    assert!(preferences(&s).full_context);
    invoke(&s, "model compact on");
    assert_eq!(preferences(&s).compact_at, 500000);
    let gateway = GatewayFile::open(s.home()).unwrap();
    let d = gateway.snapshot();
    let mut cfg = d.settings.clone();
    cfg.preferences
        .visible
        .insert("client".into(), vec!["relay".into()]);
    cfg.preferences
        .picked_models
        .insert("other".into(), vec!["relay/b".into()]);
    cfg.preferences
        .model_ids
        .insert("relay/local".into(), "upstream".into());
    gateway.replace(&d.revision(), cfg).unwrap();
    let shown = invoke(&s, "visible");
    assert!(shown.contains("client\trelay") && shown.contains("other\tall · only picked: relay/b"));
    assert!(invoke(&s, "model id relay/upstream").contains("relay/local"));
    assert!(invoke(&s, "model ids").contains("relay/local\tupstream"));
    for arg in [
        "visible client",
        "visible unknown all",
        "model suffix unknown off",
        "model suffix unknown",
    ] {
        assert!(reject(&s, arg).contains("T4"));
    }
    for arg in ["model id relay/a new", "model id relay/local --reset"] {
        assert!(reject(&s, arg).contains("routing groups"));
    }
}
#[test]
fn reset_orphaned_spec_without_editing_another_provider() {
    let s = fixture();
    seed(&s);
    invoke(
        &s,
        "model spec relay/a --output 8k --vision on --reasoning low",
    );
    invoke(&s, "model price relay/a 1,2,3,4");
    invoke(&s, "provider rm relay");
    let before = fs::read(s.path("v2/providers.json")).unwrap();
    assert!(invoke(&s, "model specs-of relay/a --reset").contains("reset"));
    let prefs = preferences(&s);
    assert!(
        prefs.model_outputs.is_empty()
            && prefs.model_images.is_empty()
            && prefs.model_efforts.is_empty()
    );
    assert!(prefs.model_prices.contains_key("relay/a"));
    assert_eq!(fs::read(s.path("v2/providers.json")).unwrap(), before);
    reject(&s, "model spec relay/a --reset");
    reject(&s, "model price relay/a");
    assert!(invoke(&s, "model prices").contains("relay/a"));
}
#[test]
fn mirror_failure_identifies_saved_output_and_pending_context() {
    let s = fixture();
    seed(&s);
    fs::write(s.path("settings.json"), b"[]").unwrap();
    let err = run(
        s.home(),
        &[
            "model",
            "spec",
            "relay/a",
            "--context",
            "200k",
            "--output",
            "16k",
        ],
    )
    .unwrap_err()
    .to_string();
    assert_eq!(preferences(&s).model_outputs["relay/a"], 16000);
    assert!(contexts(&s).is_empty());
    assert!(
        err.contains("Saved output") && err.contains("port") && err.contains("context"),
        "{err}"
    );
}
#[test]
fn reset_requires_an_override_and_handles_a_removed_provider() {
    let s = fixture();
    seed(&s);
    for cmd in [
        "model ctx relay/a --reset",
        "model output relay/a --reset",
        "model price * 1,2,3,4",
        "model price *",
        "model price missing/a",
        "model disable",
        "model compact off 100",
        "model names extra",
    ] {
        reject(&s, cmd);
    }
    assert!(invoke(&s, "model price relay/a").contains("no price"));
    invoke(&s, "model price a 4,3,2,1");
    assert!(invoke(&s, "model price relay/a").contains("4,3,2,1 USD"));
    invoke(&s, "model price a --reset");
    invoke(&s, "model price Alpha 1,2,3,4");
    assert!(invoke(&s, "model price */ALPHA").contains("1,2,3,4"));
    invoke(&s, "model price alpha --reset");
    invoke(&s, "model output relay/a 5k");
    invoke(&s, "model wire relay/a vendor/a");
    invoke(&s, "model price RELAY/a 1,2,3,4");
    assert!(preferences(&s).model_prices.contains_key("relay/a"));
    invoke(&s, "provider rm relay");
    invoke(&s, "model wire relay/a --reset");
    assert!(preferences(&s).model_wires.is_empty());
    assert_eq!(preferences(&s).model_outputs["relay/a"], 5000);
    for verb in ["price", "output"] {
        invoke(&s, &format!("model {verb} relay/a --reset"));
    }
    let prefs = preferences(&s);
    assert!(
        prefs.model_wires.is_empty()
            && prefs.model_prices.is_empty()
            && prefs.model_outputs.is_empty()
    );
}

#[test]
fn prices_sort_tiers_and_usage_aliases_do_not_change_wire_names() {
    let s = fixture();
    seed(&s);
    for arg in [
        "model price relay/a 1,2,3",
        "model price relay/a 1,2,3,-4",
        "model price relay/a 1,2,3,NaN",
        "model price */* 1,2,3,4",
        "model price relay/missing 1,2,3,4",
        "model price relay/a 1,2,3,4 --tier 10 1,2,3,4 --tier 10 4,3,2,1",
    ] {
        reject(&s, arg);
    }
    invoke(
        &s,
        "model cost relay/a 1/2/3/4 --tier=20k 5,6,7,8,9 --tier 10k 2 3 4 5",
    );
    let prices = invoke(&s, "model prices");
    assert!(
        prices.contains("--tier 10000 2,3,4,5,0 --tier 20000 5,6,7,8,9"),
        "{prices}"
    );
    invoke(&s, "model price */Upper 1,2,3,4");
    assert!(preferences(&s).model_prices.contains_key("*/upper"));
    invoke(&s, "model price relay/a --default");
    assert!(!preferences(&s).model_prices.contains_key("relay/a"));
    assert_eq!(invoke(&s, "model alias a b"), "a · counted as b\n");
    invoke(&s, "model alias B c");
    assert!(invoke(&s, "model alias A").contains("b → c"));
    reject(&s, "model alias c a");
    assert_eq!(preferences(&s).upstream("relay", "a"), "a");
    invoke(&s, "model alias A reset");
    assert_eq!(preferences(&s).usage_aliases.len(), 1);
}

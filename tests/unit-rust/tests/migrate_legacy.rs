//! What 0.1.17 accepted, where it looked and whose calls it counted.
use moepie_core::{migrate::*, usage::SqliteLedger};
use std::fs;

#[path = "migrate/support.rs"]
mod support;
use support::*;

#[test]
fn records_that_worked_before_are_not_isolated() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let url = "https://example.invalid/v1";
    let file = serde_json::json!({"providers": [
        {"id": "empty", "chat": url, "key": "synthetic-a", "keys": [{"name": "none"}, {"key": null}]},
        {"id": "list", "chat": url, "key": "synthetic-b", "extraBody": []},
        {"id": "text", "chat": url, "key": "synthetic-c", "extraBody": ""},
        {"id": "case", "chat": url, "key": "synthetic-value-one",
         "accountModels": {"53EB0D7E56": ["m1"]}, "accountProxies": {" 53eb0d7e56 ": "direct"},
         "accountConcurrency": {"53EB0d7e56": 5000, " Someone": 2, "": 3}},
    ]});
    fs::write(root.join("providers.json"), file.to_string()).unwrap();
    let c = Control::default();
    let report = c.job(&env).import_legacy(false).unwrap();
    assert!(
        report.contains("Providers: 4. Keys: 4. Isolated: 0."),
        "{report}"
    );
    let data = json(root.join("v2/providers.json"));
    let case = &data["providers"][3];
    let key = &case["keys"][0];
    assert_eq!(key["models"], serde_json::json!(["m1"]));
    assert_eq!(key["proxy"], "direct");
    assert_eq!(key["maxConcurrency"], 1000);
    assert_eq!(
        case["accounts"],
        serde_json::json!({"accountConcurrency": {"someone": 2}})
    );
}

#[test]
fn calls_of_a_sign_in_are_never_a_providers() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let file = serde_json::json!({
        "providers": [
            {"id": "my-relay", "chat": "https://relay.invalid/v1", "key": "synthetic-value-one",
             "was": ["claude", "older", "sample", "stopped", "my-relay-plugin"]},
            {"id": "unsafe", "chat": "https://relay.invalid/v1?a=b", "was": ["old-id"], "gave": "x"},
        ],
        "deleted": [{"id": "gone", "at": "2025-06-01T00:00:00Z", "was": ["codex", "elder"]}],
    });
    fs::write(root.join("providers.json"), file.to_string()).unwrap();
    fs::write(
        root.join("plugins.json"),
        r#"{"plugins":[{"spec":"one"},{"spec":"two","off":true}]}"#,
    )
    .unwrap();
    fs::write(
        root.join("plugin-providers.json"),
        r#"[{"id":"sample","spec":"one"},{"id":"my-relay","spec":"one"},{"id":"stopped","spec":"two"}]"#,
    )
    .unwrap();
    fs::write(
        root.join("usage.jsonl"),
        "{\"t\":\"2025-01-01T00:00:00Z\",\"provider\":\"claude\",\"providerKeyId\":\"53eb0d7e56\"}\n",
    )
    .unwrap();
    let c = Control::default();
    c.job(&env).import_legacy(false).unwrap();
    let v2 = root.join("v2");
    let names = Attribution::open(&v2).unwrap();
    let at = "2025-01-01T00:00:00Z".parse().unwrap();
    for (id, owner) in [
        ("claude", "claude"),
        ("codex", "codex"),
        ("sample", "sample"),
        ("my-relay-plugin", "my-relay-plugin"),
        // Calls of its own, or of a plugin that is off, are the provider's.
        ("older", "my-relay"),
        ("stopped", "my-relay"),
        ("elder", "gone"),
        // Isolated, and still the one that made them.
        ("old-id", "unsafe"),
    ] {
        assert_eq!(names.owner(id, at), owner, "{id}");
    }
    let db = SqliteLedger::open(&v2).unwrap();
    let call = db.request(1).unwrap().unwrap().record;
    db.close().unwrap();
    assert_eq!(call.provider, "claude");
    assert_eq!(call.provider_key_id, "53eb0d7e56");
}

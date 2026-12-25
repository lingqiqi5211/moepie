use super::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const CHAT: &str = "https://r.invalid/v1";
const ID: &str = "53eb0d7e56";

fn import(provider: Value, call: &str, files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let (tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    fs::write(
        root.join("providers.json"),
        json!({"providers":[provider]}).to_string(),
    )
    .unwrap();
    fs::write(
        root.join("usage.jsonl"),
        format!(
            "{}\n",
            json!({"t":"2025-01-01T00:00:00Z","provider":call,"providerKeyId":ID})
        ),
    )
    .unwrap();
    for (name, text) in files {
        fs::write(root.join(name), text).unwrap();
    }
    Control::default().job(&env).import_legacy(false).unwrap();
    (tmp, root.join("v2"))
}

fn key_of_call(v2: &Path) -> String {
    let db = SqliteLedger::open(v2).unwrap();
    let call = db.request(1).unwrap().unwrap().record;
    db.close().unwrap();
    call.provider_key_id
}

const PLUGINS: &str =
    r#"{"plugins":[{"spec":"@magpie-community/opencode-cursor-auth"},{"spec":"one"}]}"#;
fn plugin_owner(list: Option<&str>, alias: &str, expected: &str) {
    let mut files = vec![
        ("plugins.json.bak", PLUGINS),
        (
            "plugin-providers.json",
            r#"[{"id":"cursor","spec":"@magpie-community/opencode-cursor-auth"},{"id":"sample","spec":"one"},{"id":"claude","spec":"one"}]"#,
        ),
    ];
    if let Some(text) = list {
        files.push(("plugins.json", text));
    }
    let p = json!({"id":"my-relay","chat":CHAT,"key":"synthetic-value-one","was":[alias]});
    let (_tmp, v2) = import(p, alias, &files);
    let owners = Attribution::open(&v2).unwrap();
    assert_eq!(
        owners.owner(alias, "2025-01-01T00:00:00Z".parse().unwrap()),
        expected
    );
    let ids = json(v2.join("key-ids.json"));
    let id = if expected == "my-relay" {
        ids[expected][ID].as_str().unwrap()
    } else {
        ID
    };
    assert_eq!(key_of_call(&v2), id);
}

#[test]
fn retired_plugins_do_not_claim_suffixed_aliases() {
    plugin_owner(Some(PLUGINS), "cursor-plugin", "my-relay");
    plugin_owner(Some(PLUGINS), "claude-plugin", "claude-plugin");
    plugin_owner(Some(PLUGINS), "cursor", "cursor");
    // Even a custom endpoint under the retired name cannot force a suffix.
    for (name, alias) in [("cursor", "cursor-plugin"), ("sample", "sample-plugin")] {
        let providers = if name == "cursor" {
            r#"[{"id":"cursor","spec":"one"}]"#
        } else {
            r#"[{"id":"sample","spec":"one"},{"id":"sample","spec":"one"}]"#
        };
        let id = if name == "cursor" { name } else { "relay" };
        let p = json!({"id":id,"chat":CHAT,"key":"synthetic-value-one","was":[alias]});
        let (_tmp, v2) = import(
            p,
            alias,
            &[
                ("plugins.json", PLUGINS),
                ("plugin-providers.json", providers),
            ],
        );
        assert_eq!(key_of_call(&v2), json(v2.join("key-ids.json"))[id][ID]);
    }
}
#[test]
fn damaged_plugin_list_uses_backup_but_missing_does_not() {
    plugin_owner(Some("{"), "sample", "sample");
    plugin_owner(None, "sample", "my-relay");
    plugin_owner(Some(r#"{"plugins":[]}"#), "sample", "my-relay");
}
#[test]
fn plugin_list_with_bom_matches_the_legacy_decoder() {
    // A real 0.1.17 plugin.Load returns zero plugins here, even with a backup.
    plugin_owner(Some(&format!("\u{feff}{PLUGINS}")), "sample", "my-relay");
}

#[test]
fn padded_key_keeps_one_id_for_repeated_raw_spellings() {
    let p = json!({"id":"r","chat":CHAT,"keys":[{"key":" synthetic-value-one "},{"key":" synthetic-value-one "}]});
    let (_tmp, v2) = import(p, "r", &[]);
    let id = key_of_call(&v2);
    let ids = json(v2.join("key-ids.json"));
    assert_eq!(ids["r"]["f2ec3a6612"], id);
    assert_eq!(ids["r"][ID], id);
    assert_eq!(id.len(), 32);
}

#[test]
fn padded_key_keeps_its_proxy_and_history() {
    let p = json!({"id":"r","chat":CHAT,"keys":[{"key":" synthetic-value-one "},{"key":"synthetic-value-one"}],"accountProxies":{ID:"direct"}});
    let (_tmp, v2) = import(p, "r", &[]);
    let data = json(v2.join("providers.json"));
    let p = &data["providers"][0];
    let key = &p["keys"][0];
    assert_eq!(p["keys"].as_array().unwrap().len(), 1);
    assert_eq!(key["secret"], "synthetic-value-one");
    assert_eq!(key["proxy"], "direct");
    assert_eq!(json(v2.join("key-ids.json"))["r"][ID], key["id"]);
    assert_eq!(key_of_call(&v2), key["id"].as_str().unwrap());
    assert_eq!(p["accounts"], json!({}));
    assert!(
        fs::read_to_string(v2.join("migration.txt"))
            .unwrap()
            .contains("dropped repeated API keys")
    );
}

#[test]
fn padded_key_prefers_overrides_under_the_trimmed_fingerprint() {
    let raw = "f2ec3a6612";
    let p = json!({"id":"r","chat":CHAT,"keys":[{"key":" synthetic-value-one "}],
        "accountProxies":{raw:"http://raw.invalid",ID:"direct"},
        "accountModels":{raw:["raw"],ID:["trimmed"]},
        "accountConcurrency":{raw:7,ID:3}});
    let (_tmp, v2) = import(p, "r", &[]);
    let data = json(v2.join("providers.json"));
    let key = &data["providers"][0]["keys"][0];
    assert_eq!(key["proxy"], "direct");
    assert_eq!(key["models"], json!(["trimmed"]));
    assert_eq!(key["maxConcurrency"], 3);
    let ids = json(v2.join("key-ids.json"));
    assert_eq!(ids["r"][raw], key["id"]);
    assert_eq!(ids["r"][ID], key["id"]);
}

#[test]
fn account_settings_use_the_cleaned_values() {
    let p = json!({"id":"claude","accountModels":{"Alice":[],"Bob":[" m1 ","","m1"]},"accountProxies":{"Alice":"  ","Bob":" direct "},"accountConcurrency":{"Alice":5000,"Bob":-3}});
    let (_tmp, v2) = import(p, "claude", &[]);
    assert_eq!(
        json(v2.join("providers.json"))["providers"][0]["accounts"],
        json!({"accountModels":{"bob":["m1"]},"accountProxies":{"bob":"direct"},"accountConcurrency":{"alice":1000,"bob":0}})
    );
}

fn weight(p: Value, expected: u16) {
    let (_tmp, v2) = import(p, "r", &[]);
    let data = json(v2.join("providers.json"));
    let p = &data["providers"][0];
    assert_eq!(p["enabled"], true);
    assert_eq!(p["keys"][0]["weight"], expected);
    assert_eq!(p["keys"][0]["enabled"], true);
    let report = fs::read_to_string(v2.join("migration.txt")).unwrap();
    assert_eq!(report.contains("limited key weights"), expected == 1000);
    assert!(!v2.join("paused-keys.json").exists());
}
#[test]
fn large_primary_weight_does_not_disable_the_provider() {
    weight(
        json!({"id":"r","chat":CHAT,"key":"synthetic","keyWeight":2000}),
        1000,
    );
    weight(
        json!({"id":"r","chat":CHAT,"key":"synthetic","keyWeight":42}),
        42,
    );
}
#[test]
fn negative_list_weight_has_unit_weight() {
    weight(
        json!({"id":"r","chat":CHAT,"keys":[{"key":"synthetic","weight":-1}]}),
        1,
    );
}
#[test]
fn paused_only_keys_never_become_active_or_erase_endpoints() {
    let p = json!({"id":"r","chat":CHAT,"keys":[{"key":"synthetic-value-one","off":true}],"models":["m"]});
    let (_tmp, v2) = import(p, "r", &[]);
    let data = json(v2.join("providers.json"));
    let p = &data["providers"][0];
    assert_eq!(p["endpoints"]["chat"], CHAT);
    assert_eq!(p["models"], json!(["m"]));
    assert_eq!(p["keys"], json!([]));
    assert_eq!(p["enabled"], true);
    assert_eq!(p["accountOnly"], false);
    assert!(!v2.join("disabled").exists());
    let paused = json(v2.join("paused-keys.json"));
    let key = &paused["r"][0];
    assert_eq!(key["enabled"], false);
    assert_eq!(key["secret"], "synthetic-value-one");
    assert_eq!(key["id"], key_of_call(&v2));
    assert!(
        fs::read_to_string(v2.join("migration.txt"))
            .unwrap()
            .contains("paused-keys.json")
    );
}

#[test]
fn paused_keys_round_trip_through_provider_key() {
    use moepie_core::providers::ProviderKey;
    let until = "2030-01-02T00:00:00Z";
    let p = json!({"id":"r","chat":CHAT,"keys":[
        {"key":"synthetic-value-one","off":true,"offUntil":until,"weight":4},
        {"key":"synthetic-two","off":true}],"accountProxies":{ID:"direct"}});
    let (_tmp, v2) = import(p, "r", &[]);
    let paused: std::collections::BTreeMap<String, Vec<ProviderKey>> =
        serde_json::from_slice(&fs::read(v2.join("paused-keys.json")).unwrap()).unwrap();
    let keys = &paused["r"];
    assert_eq!(keys.len(), 2);
    assert!(keys.iter().all(|k| !k.enabled));
    assert_eq!(keys[0].id, key_of_call(&v2));
    assert_eq!(keys[0].weight, 4);
    assert_eq!(keys[0].off_until.as_deref(), Some(until));
    assert_eq!(keys[0].proxy.as_deref(), Some("direct"));
    assert_eq!(keys[1].weight, 0);
    assert!(keys[1].off_until.is_none());
    assert_eq!(
        json(v2.join("providers.json"))["providers"][0]["keys"],
        json!([])
    );
}

#[test]
fn invalid_paused_keys_isolate_the_entire_provider() {
    for issue in [
        "weight",
        "protocol",
        "control",
        "proxy",
        "provider proxy",
        "models",
    ] {
        let mut bad = json!({"key":"synthetic-value-one","off":true});
        let mut p = json!({"id":"r","chat":CHAT});
        match issue {
            "weight" => bad[issue] = json!("oops"),
            "protocol" => bad[issue] = json!("unknown"),
            "control" => bad["key"] = json!("synthetic-value-one\nbad"),
            "proxy" => p["accountProxies"] = json!({ID:"ftp://bad.invalid"}),
            "provider proxy" => p["proxy"] = json!("ftp://bad.invalid"),
            _ => p["accountModels"] = json!({ID:["a\nb"]}),
        }
        for off in [false, true] {
            p["keys"] = json!([{"key":"synthetic-first","off":off},bad]);
            let (_tmp, v2) = import(p.clone(), "r", &[]);
            let data = json(v2.join("providers.json"));
            assert_eq!(data["providers"][0]["enabled"], false, "{issue} {off}");
            assert_eq!(data["providers"][0]["keys"], json!([]));
            assert!(!v2.join("paused-keys.json").exists());
            assert!(json(v2.join("disabled/0.json")) == p);
            assert_eq!(json(v2.join("key-ids.json")), json!({}));
            let report = fs::read_to_string(v2.join("migration.txt")).unwrap();
            assert!(report.contains("Provider #0 disabled"));
            assert!(!report.contains("synthetic") && !report.contains(ID));
        }
    }
}

#[test]
fn padded_key_also_recognizes_the_untrimmed_legacy_id() {
    let p = json!({"id":"r","chat":CHAT,"keys":[{"key":" synthetic-value-one "}],"accountProxies":{"f2ec3a6612":"direct"}});
    let (_tmp, v2) = import(p, "r", &[]);
    let data = json(v2.join("providers.json"));
    let key = &data["providers"][0]["keys"][0];
    assert_eq!(key["proxy"], "direct");
    assert_eq!(json(v2.join("key-ids.json"))["r"]["f2ec3a6612"], key["id"]);
    assert_eq!(key_of_call(&v2), key["id"].as_str().unwrap());
}

struct Reprice([f64; 3]);
impl Step for Reprice {
    fn check(&self, _: &Path) -> Result<u64> {
        Ok(0)
    }
    fn install(&self, _: &Path, v2: &Path) -> Result<()> {
        let db = rusqlite::Connection::open(v2.join("usage.sqlite3")).unwrap();
        for (id, cost) in (1..).zip(self.0) {
            assert_eq!(
                db.execute(
                    "UPDATE details SET line=json_set(line,'$.cost',?1) WHERE id=?2",
                    rusqlite::params![cost, id]
                )
                .unwrap(),
                1
            );
        }
        Ok(())
    }
    fn verify(&self, _: &Path) -> Result<()> {
        Ok(())
    }
}

#[test]
fn recorded_cost_checks_bits_independently_of_call_order() {
    let original = [1e16, 1.0, 1.0];
    let permuted = [1.0, 1.0, 1e16];
    let altered = [1e16, 1.0, 0.5];
    let total = |values: [f64; 3]| values.iter().sum::<f64>().to_bits();
    assert_ne!(total(original), total(permuted));
    assert_eq!(total(original), total(altered));
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let log = original
        .map(|cost| format!("{}\n", json!({"t":"2026-01-02T00:00:00Z","cost":cost})))
        .concat();
    fs::write(root.join("usage.jsonl"), &log).unwrap();
    let c = Control::default();
    let mut job = c.job(&env);
    let wrong = Reprice(altered);
    let changed: [&dyn Step; 1] = [&wrong];
    job.steps = &changed;
    assert_eq!(job.import_legacy(false), Err(Error::Verify));
    assert!(!root.join("v2").exists());
    let reordered = Reprice(permuted);
    let same: [&dyn Step; 1] = [&reordered];
    job.steps = &same;
    let report = job.import_legacy(false).unwrap();
    assert!(report.contains("(3 priced)"));
    let db = SqliteLedger::open(&root.join("v2")).unwrap();
    assert_eq!(db.request(1).unwrap().unwrap().record.cost, Some(1.0));
    assert_eq!(db.request(3).unwrap().unwrap().record.cost, Some(1e16));
    db.close().unwrap();
    assert_eq!(fs::read_to_string(root.join("usage.jsonl")).unwrap(), log);
}

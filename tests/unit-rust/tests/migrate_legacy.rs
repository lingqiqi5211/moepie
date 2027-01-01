//! What 0.1.17 accepted, where it looked and whose calls it counted.
use moepie_core::{
    migrate::*,
    usage::{Filter, Ledger, SqliteLedger},
};
use std::fs;

#[path = "migrate/locations.rs"]
mod locations;
#[path = "migrate/records.rs"]
mod records;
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
fn legacy_provider_names_are_normalized_without_isolating_the_provider() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let source = root.join("providers.json");
    let bytes = serde_json::to_vec(&serde_json::json!({"providers": [
        {"id":"first", "name":"  Ol\u{1b}d\r\n  lab\u{7f}\u{85}el\twest ",
         "chat":"https://first.invalid/v1", "key":"synthetic-a"},
        {"id":"second", "name":"  My  Relay  ",
         "chat":"https://second.invalid/v1", "key":"synthetic-b"}
    ]}))
    .unwrap();
    fs::write(&source, &bytes).unwrap();
    let report = Control::default().job(&env).import_legacy(false).unwrap();
    assert!(
        report.contains("Providers: 2. Keys: 2. Isolated: 0."),
        "{report}"
    );
    assert_eq!(fs::read(&source).unwrap(), bytes);
    let data = json(root.join("v2/providers.json"));
    let rows = &data["providers"];
    assert_eq!(rows[0]["name"], "Old label west");
    assert_eq!(rows[1]["name"], "My  Relay");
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

#[test]
fn portable_data_yields_only_where_0_1_x_did() {
    let (_tmp, env) = sandbox("portable");
    let installed = env.config.join("moepie");
    let old = env.config.join("magpie");
    fs::remove_file(env.beside.join("moepie-data.json")).unwrap();
    let portable = env.beside.join("data");
    let fill = |dir: &std::path::Path| {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("settings.json"), "{}").unwrap();
    };
    fill(&old);
    assert_eq!(env.locate(), Ok(Some(portable.clone())));
    fill(&installed);
    assert_eq!(env.locate(), Ok(Some(portable.clone())));

    // Beside a download, installed data wins, but not a folder that 0.1.17
    // itself no longer reads.
    let mut shared = env.clone();
    shared.beside = env.home.join("Downloads");
    let data = shared.beside.join("data");
    fill(&data);
    assert_eq!(shared.locate(), Ok(Some(installed.clone())));
    fs::write(shared.beside.join(".portable"), "").unwrap();
    assert_eq!(shared.locate(), Ok(Some(data.clone())));
    fs::remove_file(shared.beside.join(".portable")).unwrap();
    fs::remove_dir_all(&installed).unwrap();
    assert_eq!(shared.locate(), Ok(Some(data.clone())));

    // Someone else's `data`: an unrelated folder, then a file.
    fs::remove_file(data.join("settings.json")).unwrap();
    fs::write(data.join("notes.txt"), "").unwrap();
    assert_eq!(shared.locate(), Ok(Some(old.clone())));
    fs::remove_dir_all(&data).unwrap();
    fs::write(&data, "").unwrap();
    assert_eq!(shared.locate(), Ok(Some(old.clone())));
    fill(&installed);
    assert_eq!(shared.locate(), Ok(Some(installed.clone())));
    #[cfg(unix)]
    {
        fs::remove_file(&data).unwrap();
        let other = env.home.join("other");
        fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&other, &data).unwrap();
        assert_eq!(shared.locate(), Ok(Some(installed.clone())));
        // Ours behind a link is refused, not passed over for older data.
        fill(&other);
        assert_eq!(shared.locate(), Err(Error::Conflict));
        fs::remove_file(&data).unwrap();
    }

    for dir in [&installed, &old] {
        fs::remove_dir_all(dir).unwrap();
    }
    let c = Control::default();
    let report = c.job(&shared).import_legacy(false).unwrap();
    assert_eq!(report, "No legacy data found.\n");
    assert!(c.events.borrow().is_empty());
}

#[test]
fn only_an_unfinished_move_blocks_the_upgrade() {
    let (_tmp, env) = sandbox("portable");
    let record = env.beside.join("moepie-data-migration.json");
    for (text, allowed) in [
        (r#"{"version":1,"state":"complete"}"#, true),
        (r#"{"version":1,"state":"failed"}"#, true),
        (r#"{"version":1,"state":"copying"}"#, false),
        (r#"{"version":2,"state":"complete"}"#, false),
        ("\0\0", false),
    ] {
        fs::write(&record, text).unwrap();
        let expected = if allowed {
            Ok(Some(env.beside.join("data")))
        } else {
            Err(Error::Moving)
        };
        assert_eq!(env.locate(), expected, "{text}");
    }
}

#[test]
fn program_and_configuration_folders_follow_0_1_x() {
    use moepie_cli::{beside, config_home, plain};
    use std::path::{Path, PathBuf};
    let base = moepie_unit_tests::temp_dir();
    let home = base.join("home");
    for ignored in [None, Some(""), Some("cfg")] {
        assert_eq!(
            config_home(&home, ignored.map(Into::into)),
            home.join(".config")
        );
    }
    let chosen = base.join("cfg");
    assert_eq!(config_home(&home, Some(chosen.clone().into())), chosen);

    let near =
        |exe: &Path, image: &Path, mount: &Path| beside(exe, Some(image), Some(mount)).unwrap();
    let (image, mount) = (base.join("apps/M.AppImage"), base.join("mount"));
    let inside = mount.join("usr/bin/magpie");
    assert_eq!(near(&inside, &image, &mount), base.join("apps"));
    // Started from another AppImage's terminal, or with the variable empty.
    let exe = base.join("tools/moepie");
    assert_eq!(near(&exe, &image, &mount), base.join("tools"));
    assert_eq!(near(&exe, Path::new(""), &base), base.join("tools"));
    assert_eq!(beside(&exe, None, None).unwrap(), base.join("tools"));
    for name in ["Moepie.app", "moepie.APP"] {
        let exe = base.join(name).join("Contents/MacOS/moepie");
        assert_eq!(beside(&exe, None, None).unwrap(), base);
    }
    let exe = base.join("plain/Contents/MacOS/moepie");
    assert_eq!(
        beside(&exe, None, None).unwrap(),
        base.join("plain/Contents/MacOS")
    );
    assert_eq!(plain(base.clone()), base);
    if cfg!(windows) {
        for (from, to) in [
            (r"\\?\C:\a\b.exe", r"C:\a\b.exe"),
            (r"\\?\UNC\srv\share\a", r"\\srv\share\a"),
        ] {
            assert_eq!(plain(from.into()), PathBuf::from(to));
        }
    }
}

#[test]
fn damaged_settings_use_their_backup_and_clears_keep_their_model() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let call = |model: &str| {
        format!(
            "{{\"t\":\"2026-01-01T00:00:00Z\",\"provider\":\"east\",\"model\":\"{model}\",\"in\":1}}\n"
        )
    };
    let log = format!("{}{}", call("m"), call("other"));
    fs::write(root.join("usage.jsonl"), log).unwrap();
    let c = Control::default();
    let job = c.job(&env);
    // 0.1.x never writes a clear of a provider without its model.
    let settings = root.join("settings.json");
    let clear = |more: &str| {
        format!(r#"{{"usageCleared":[{{"provider":"east",{more}"at":1767312000000}}]}}"#)
    };
    fs::write(&settings, clear("")).unwrap();
    assert!(
        job.import_legacy(true)
            .unwrap()
            .contains("usageCleared #0 skipped")
    );

    fs::write(&settings, "broken").unwrap();
    let backup = format!("\u{feff}{}", clear(r#""model":"m","#));
    fs::write(root.join("settings.json.bak"), backup).unwrap();
    fs::write(root.join("caller-keys.json"), "\0\0").unwrap();
    fs::write(root.join("caller-keys.json.bak"), "\u{feff}[]").unwrap();
    let report = job.import_legacy(false).unwrap();
    for name in ["settings", "caller-keys"] {
        assert!(
            report.contains(&format!("Using {name}.json.bak.")),
            "{report}"
        );
    }
    let db = SqliteLedger::open(&root.join("v2")).unwrap();
    assert_eq!(db.totals(&Filter::default()).unwrap().requests, 1);
    db.close().unwrap();
}

#[test]
fn rollback_leaves_its_report_and_survives_a_damaged_ledger() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    fs::write(
        root.join("usage.jsonl"),
        "{\"t\":\"2026-01-01T00:00:00Z\",\"source\":\"probe\",\"kind\":\"model_list\",\"rejected\":true}\n",
    )
    .unwrap();
    let before = image(&root);
    let c = Control::default();
    let job = c.job(&env);
    job.import_legacy(false).unwrap();
    let v2 = root.join("v2");
    let db = SqliteLedger::open(&v2).unwrap();
    let call = db.request(1).unwrap().unwrap().record;
    db.close().unwrap();
    assert_eq!((call.source.as_str(), call.rejected), ("probe", true));
    assert_eq!(call.kind, "model_list");

    fs::write(v2.join("usage.sqlite3"), "broken").unwrap();
    let report = job.rollback().unwrap();
    assert!(
        report.contains("The usage database could not be read"),
        "{report}"
    );
    let moved = sibling(&root, "moepie-0.2.x-");
    assert_eq!(
        fs::read_to_string(moved.join("v2/rollback.txt")).unwrap(),
        report
    );
    assert_eq!(after_recovery(&root, &before), before);
}

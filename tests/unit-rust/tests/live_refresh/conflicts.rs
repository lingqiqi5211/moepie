use super::*;
use moepie_core::{
    catalog::Model,
    clock::SystemClock,
    gateway_settings::{GatewayFile, GatewaySettings, Inputs},
};
use serde_json::value::to_raw_value;
use std::{fs, path::PathBuf};

struct Home(PathBuf);
impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn setup(label: &str) -> (Home, Runtime, ProviderFile) {
    let root = std::env::temp_dir().join(format!("live-conflict-{}-{label}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let home = Home(root);
    Inputs::initialize(&home.0, Default::default()).unwrap();
    let file = ProviderFile::open(&home.0.join("v2/providers.json")).unwrap();
    let mut p = ProviderSettings::new("p");
    p.endpoints.chat = Some("http://127.0.0.1/v1".into());
    p.models.push("gpt-4".into());
    // With keys, proxy_for also observes an inherited provider proxy. Exercise
    // the provider check independently for an anonymous listing.
    if label != "provider" {
        p.add_key("sample-test-only", None).unwrap();
        p.add_key("sample-reserve-only", None).unwrap();
        if label == "pause" {
            p.keys[1].enabled = false;
        }
    }
    p.discovery
        .insert("autoInclude".into(), to_raw_value(&["gpt-*"]).unwrap());
    file.insert(p).unwrap();
    fs::write(home.0.join("v2/models.dev.json"), r#"{"fetched":"1970-01-01T00:00:00Z","api":{"test":{"models":{"gpt-5":{"limit":{"context":4096}}}}}}"#).unwrap();
    let runtime = Runtime::open(&home.0, Arc::new(SystemClock)).unwrap();
    (home, runtime, file)
}

fn listing(ids: &[&str], time: i64) -> Live {
    Live {
        fetched_at: Some(Timestamp::from_second(time).unwrap().to_string()),
        models: ids
            .iter()
            .map(|id| Model {
                id: (*id).into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

fn edit(home: &Home, change: &str) {
    let editor = ProviderFile::open(&home.0.join("v2/providers.json")).unwrap();
    let revision = editor.snapshot().get("p").unwrap().revision();
    editor
        .update("p", &revision, |row| {
            row.name = "edited".into();
            match change {
                "disabled" => row.enabled = false,
                "provider" => row.proxy = Some("direct".into()),
                "key" => row.keys[0].proxy = Some("direct".into()),
                "url" => {
                    row.discovery.insert(
                        "modelsURL".into(),
                        to_raw_value("http://127.0.0.1/changed/models").unwrap(),
                    );
                }
                "secret" => row.replace_key(&row.keys[1].id.clone(), "sample-rotated")?,
                "pause" => row.keys[1].off_until = Some(Timestamp::MAX.to_string()),
                "off" => row.keys[1].enabled = false,
                "plan" => row.keys[1].plan = Some("coding".into()),
                "protocol" => row.keys[1].protocol = Some(moepie_core::providers::Protocol::Chat),
                "headers" => {
                    row.headers.insert("X-Source".into(), "another".into());
                }
                "auth" => row.auth_header = Some("bearer".into()),
                "preset" => row.preset = Some("custom".into()),
                "id" => row.keys[1].id = "replacement".into(),
                "reorder" => row.keys.swap(0, 1),
                "remove" => row.keys.truncate(1),
                "decision" => row.decide = Some("http://127.0.0.1/decision/v1".into()),
                "endpoint" => row.endpoints.chat = Some("http://127.0.0.1/new/v1".into()),
                "rule" => {
                    row.discovery.remove("autoInclude");
                }
                _ => (),
            }
            Ok(())
        })
        .unwrap();
    let gateway = GatewayFile::open(&home.0).unwrap();
    let mut settings = GatewaySettings::default();
    match change {
        "global" => settings.proxy = "direct".into(),
        "temporary" => {
            settings
                .provider_off_until
                .insert("p".into(), Timestamp::MAX);
        }
        "alias" => {
            settings
                .preferences
                .model_ids
                .insert("p/gpt-local".into(), "gpt-5".into());
        }
        "cache" => {
            LiveCache::new(&home.0.join("v2"), "p")
                .store(listing(&["gpt-6"], 3))
                .unwrap();
        }
        _ => (),
    }
    gateway
        .replace(&gateway.snapshot().revision(), settings)
        .unwrap();
}

#[test]
fn only_revision_conflicts_get_two_retries_and_save_errors_are_visible() {
    for error in [
        ProviderError::Io,
        ProviderError::Backup,
        ProviderError::Busy,
    ] {
        assert_eq!(
            retry_conflicts(Err(error.into()), || panic!("unexpected retry")),
            Err(ListError::Provider(None))
        );
    }
    let mut count = 0;
    let failed = retry_conflicts(Err(ProviderError::Conflict.into()), || {
        count += 1;
        Err(ProviderError::Conflict.into())
    });
    assert_eq!(count, 2);
    assert_eq!(failed, Err(ListError::Provider(None)));
    let mut attempts = 0;
    let success = retry_conflicts(Err(ProviderError::Conflict.into()), || {
        attempts += 1;
        if attempts == 1 {
            Err(ProviderError::Conflict.into())
        } else {
            Ok(())
        }
    });
    assert_eq!(success, Ok(()));
    assert_eq!(attempts, 2);
}

#[test]
fn new_discovery_inputs_block_removals_as_well_as_additions() {
    for change in [
        "url", "secret", "pause", "off", "plan", "protocol", "headers", "auth", "preset", "id",
        "reorder", "remove",
    ] {
        let (home, runtime, file) = setup(change);
        let frame = runtime.pin();
        let p = frame.generation.providers.get("p").unwrap();
        let cache = LiveCache::new(&home.0.join("v2"), "p");
        let old = listing(&["gpt-4"], 1);
        let result = Refresh {
            live: listing(&["gpt-5"], 2),
            ..Default::default()
        };
        cache.store(result.live.clone()).unwrap();
        edit(&home, change);
        let pending = Pending {
            runtime: &runtime,
            p,
            old: Some(&old),
            result: &result,
        };
        assert_eq!(
            pending.apply(&file, &frame),
            Err(ListError::Fetch(FetchError::Conflict)),
            "{change}"
        );
        let rows = file.reload().unwrap();
        let current = rows.get("p").unwrap();
        assert_eq!(current.models, ["gpt-4"], "{change}");
        assert!(!current.discovery.contains_key("delisted"), "{change}");
        assert_eq!(cache.load().unwrap().unwrap().value.models[0].id, "gpt-5");
    }
}

#[test]
fn same_row_conflicts_reapply_only_the_original_delta_with_current_policy() {
    for change in [
        "name",
        "alias",
        "rule",
        "disabled",
        "temporary",
        "provider",
        "global",
        "key",
        "endpoint",
        "decision",
        "cache",
    ] {
        let (home, runtime, file) = setup(change);
        let frame = runtime.pin();
        let p = frame.generation.providers.get("p").unwrap();
        let cache = LiveCache::new(&home.0.join("v2"), "p");
        let old = listing(&["gpt-4", "gpt-deleted"], 1);
        cache.store(old.clone()).unwrap();
        let result = Refresh {
            live: listing(&["gpt-4", "gpt-deleted", "gpt-5"], 2),
            ..Default::default()
        };
        let pending = Pending {
            runtime: &runtime,
            p,
            old: Some(&old),
            result: &result,
        };
        let (_sender, stop) = watch::channel(());
        let saved = commit_pair(
            &stop,
            || {
                cache.store(result.live.clone())?;
                edit(&home, change);
                Ok(())
            },
            || pending.apply(&file, &frame),
        );
        let set = file.reload().unwrap();
        let after = set.get("p").unwrap();
        assert_eq!(after.name, "edited");
        let expected = match change {
            "name" => vec!["gpt-5", "gpt-4"],
            "alias" => vec!["gpt-local", "gpt-4"],
            _ => vec!["gpt-4"],
        };
        assert_eq!(after.models, expected, "{change}");
        let outcome = if matches!(change, "name" | "alias" | "rule") {
            Ok(())
        } else {
            Err(ListError::Fetch(FetchError::Conflict))
        };
        assert_eq!(saved, outcome, "{change}");
        let stamp = if change == "cache" { 3 } else { 2 };
        assert_eq!(
            cache
                .load()
                .unwrap()
                .unwrap()
                .value
                .timestamp()
                .unwrap()
                .as_second(),
            stamp
        );
    }
}

use super::*;
use moepie_core::catalog::{Discovery, Live, LiveCache, Model, Refresh, RefreshInput};

fn live(ids: &[&str]) -> Live {
    Live {
        models: ids
            .iter()
            .map(|id| Model {
                id: (*id).into(),
                ..Default::default()
            })
            .collect(),
        fetched_at: Some(now().to_string()),
        ..Default::default()
    }
}
fn selection(models: &[&str], gone: &[&str], from: &[&str]) -> TestSandbox {
    let s = fixture();
    let mut p = ProviderSettings::new("relay");
    p.endpoints.chat = Some("https://relay.invalid/v1".into());
    p.add_key("synthetic-picks", None).unwrap();
    p.models = models.iter().map(|m| (*m).into()).collect();
    for (name, ids) in [("delisted", gone), ("pickedFrom", from)] {
        p.discovery
            .insert(name.into(), serde_json::value::to_raw_value(ids).unwrap());
    }
    providers(&s).insert(p).unwrap();
    LiveCache::new(&s.path("v2"), "relay")
        .store(live(&["a", "b", "c"]))
        .unwrap();
    s
}
fn discovery(s: &TestSandbox) -> Discovery {
    Discovery::read(providers(s).snapshot().get("relay").unwrap()).unwrap()
}
#[test]
fn removing_a_provider_discards_only_its_live_cache_and_backup() {
    let s = selection(&["a"], &[], &[]);
    let cache = LiveCache::new(&s.path("v2"), "relay");
    let other = LiveCache::new(&s.path("v2"), "other");
    let backup = cache.path().with_added_extension("bak");
    fs::copy(cache.path(), &backup).unwrap();
    other.store(live(&["other"])).unwrap();
    let keep = cache.path().with_added_extension("keep");
    fs::write(&keep, b"keep").unwrap();
    invoke(&s, "provider rm relay");
    assert!(!cache.path().exists() && !backup.exists());
    assert_eq!(fs::read(keep).unwrap(), b"keep");
    assert_eq!(other.load().unwrap().unwrap().value.models[0].id, "other");
    seed(&s);
    assert!(cache.load().unwrap().is_none());
}
#[test]
fn all_reports_the_exposed_set_instead_of_the_empty_pick_list() {
    let s = selection(&["a", "b"], &[], &["a", "b", "c"]);
    let text = invoke(&s, "provider models relay all");
    assert!(text.contains("2 → 3") && !text.contains("- a, b"), "{text}");
}
#[test]
fn intentionally_hidden_models_do_not_offer_a_bulk_reveal() {
    for cmd in [
        "provider off relay",
        "provider listed relay no",
        "provider models relay none",
    ] {
        let s = selection(&["a"], &[], &["a", "b", "c"]);
        assert!(invoke(&s, "models").contains("not exposed"));
        invoke(&s, cmd);
        assert!(!invoke(&s, "models").contains("not exposed"), "{cmd}");
    }
}
#[test]
fn none_stays_empty_after_delisted_models_return() {
    let s = selection(&[], &["gone"], &["gone"]);
    invoke(&s, "provider models relay none");
    let d = discovery(&s);
    assert!(d.no_models && d.delisted.is_empty() && d.picked_from.is_none());
    let refresh = Refresh {
        live: live(&["gone", "a"]),
        ..Default::default()
    };
    let next = refresh
        .preview(RefreshInput {
            source: providers(&s).snapshot().get("relay").unwrap(),
            old: Some(&live(&["a"])),
            prefs: &Default::default(),
            db: &Default::default(),
        })
        .unwrap();
    assert!(next.models.is_empty());
}
#[test]
fn default_modes_clear_even_the_last_suspended_pick() {
    for command in ["models relay all", "models relay best", "set relay models="] {
        let s = selection(&[], &["gone"], &["gone"]);
        invoke(&s, &format!("provider {command}"));
        let d = discovery(&s);
        assert!(d.delisted.is_empty() && d.picked_from.is_none() && !d.no_models);
        assert_eq!(d.best_in_family, command.ends_with("best"));
        assert!(invoke(&s, "provider relay").contains('✓'));
    }
}
#[test]
fn manually_excluding_an_automatic_pick_records_the_current_list() {
    for command in [
        "models relay -c",
        "models relay a b",
        "set relay models=a,b",
    ] {
        let s = selection(&["a", "b"], &[], &["a", "b"]);
        assert!(invoke(&s, "provider relay").contains("✓ c"));
        invoke(&s, &format!("provider {command}"));
        assert_eq!(
            providers(&s).snapshot().get("relay").unwrap().models,
            ["a", "b"]
        );
        assert_eq!(discovery(&s).picked_from.unwrap(), ["a", "b", "c"]);
        assert!(!invoke(&s, "provider relay").contains("✓ c"));
    }
}
fn catalog_with(s: &TestSandbox, available: &[&str]) -> moepie_core::catalog::Snapshot {
    moepie_core::catalog::Snapshot::build(
        &providers(s).snapshot(),
        &Default::default(),
        Default::default(),
        &std::collections::HashMap::from([("relay".into(), live(available))]),
        now(),
    )
    .unwrap()
}

#[test]
fn saving_the_same_ids_after_discovery_deselects_the_new_exposed_model() {
    let s = selection(&["a", "b"], &[], &["a", "b"]);
    let catalog = catalog_with(&s, &["a", "b", "new"]);
    let set = providers(&s).snapshot();
    let original = &set.providers[0];
    let mut edit = original.clone();
    assert!(
        catalog
            .listing("relay")
            .unwrap()
            .exposed
            .iter()
            .any(|e| e.model.id == "new")
    );
    catalog.save_picks(original, &mut edit).unwrap();
    assert_eq!(edit.models, original.models);
    assert_eq!(
        Discovery::read(&edit).unwrap().picked_from.unwrap(),
        ["a", "b", "new"]
    );
    providers(&s)
        .update("relay", &original.revision(), |p| {
            *p = edit;
            Ok(())
        })
        .unwrap();
    let after = catalog_with(&s, &["a", "b", "new"]);
    assert_eq!(
        after
            .listing("relay")
            .unwrap()
            .exposed
            .iter()
            .map(|e| e.model.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
}

#[test]
fn changing_other_picks_keeps_prior_exclusions_while_one_is_delisted() {
    let s = selection(&["a"], &["gone"], &["a", "previously-hidden"]);
    let set = providers(&s).snapshot();
    let original = &set.providers[0];
    let mut edit = original.clone();
    edit.models = vec!["b".into()];
    catalog_with(&s, &["a", "b"])
        .save_picks(original, &mut edit)
        .unwrap();
    let d = Discovery::read(&edit).unwrap();
    assert_eq!(d.delisted, ["gone"]);
    assert_eq!(d.picked_from.unwrap(), ["a", "b", "previously-hidden"]);
}

#[test]
fn repeated_selection_preserves_history_and_partial_lists_keep_old_exclusions() {
    let s = selection(&["a"], &["b", "gone"], &["a", "b", "past"]);
    invoke(&s, "provider models relay a");
    let d = discovery(&s);
    assert_eq!(d.delisted, ["b", "gone"]);
    assert_eq!(d.picked_from.unwrap(), ["a", "b", "past"]);
    invoke(&s, "provider set relay models=a,b");
    let d = discovery(&s);
    assert_eq!(d.delisted, ["gone"]);
    assert_eq!(d.picked_from.unwrap(), ["a", "b", "c", "past"]);
    invoke(&s, "provider models relay none");
    invoke(&s, "provider set relay models=a");
    let d = discovery(&s);
    assert!(!d.no_models && !d.best_in_family && d.delisted.is_empty());
    assert_eq!(d.picked_from.unwrap(), ["a", "b", "c"]);
}

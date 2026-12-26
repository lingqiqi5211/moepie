use super::*;
use moepie_core::catalog::{Discovery, Live, LiveCache, Model, Refresh};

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
        .preview(
            providers(&s).snapshot().get("relay").unwrap(),
            Some(&live(&["a"])),
            &Default::default(),
            &Default::default(),
        )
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

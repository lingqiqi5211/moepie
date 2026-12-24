use std::collections::HashSet;

use moepie_core::providers::{PresetKind, Presets, presets};
use serde_json::Value;

#[test]
fn all_go_presets_regions_and_aliases_match_field_for_field() {
    // Independent output of 53919f2f82's Go initializers, including fields
    // normally excluded by json:"-". See providers-coverage.md for extraction.
    let fixture = include_str!("../fixtures/presets-0.1.17.json");
    let expected: Value = serde_json::from_str(fixture).unwrap();
    let data: Value = toml::from_str(include_str!("../../../configs/presets.toml")).unwrap();
    let old: Presets = serde_json::from_str(fixture).unwrap();
    let builtins = presets();
    assert_eq!(builtins.presets.len(), 65);
    assert_eq!(old.presets.len(), 65);
    let mut seen = HashSet::new();
    for (i, preset) in builtins.presets.iter().enumerate() {
        assert!(seen.insert(&preset.id));
        assert_eq!(data["presets"][i], expected["presets"][i], "{}", preset.id);
        assert_eq!(preset, &old.presets[i]);
        assert_eq!(builtins.get(&preset.id), Some(preset));
        let mut regions = HashSet::new();
        for region in &preset.regions {
            assert!(regions.insert(&region.id));
        }
    }
    assert_eq!(builtins.aliases, old.aliases);
    assert_eq!(data["aliases"], expected["aliases"]);
    use PresetKind::*;
    assert_eq!(
        [Vendor, Relay, Local, Remote].map(|kind| builtins
            .presets
            .iter()
            .filter(|p| p.kind == kind)
            .count()),
        [40, 19, 5, 1]
    );
}

#[test]
fn picker_keeps_old_ids_regions_and_their_own_links() {
    let list = presets();
    for (id, (canonical, region)) in &list.aliases {
        let choice = list.select(id, None).unwrap();
        assert_eq!(&choice.preset.id, canonical);
        assert_eq!(choice.region.map_or("", |r| r.id.as_str()), region);
    }
    for p in &list.presets {
        let default = list.select(&p.id, None).unwrap();
        assert_eq!(default.endpoints.chat, p.chat);
        assert_eq!(default.decide, p.decide.as_deref());
        for r in &p.regions {
            let c = list.select(&p.id, Some(&r.id)).unwrap();
            assert_eq!(c.endpoints.chat, r.chat);
            assert_eq!(c.endpoints.anthropic, r.anthropic);
            assert_eq!(c.endpoints.responses, r.responses);
            assert_eq!(c.decide, r.decide.as_deref().or(p.decide.as_deref()));
            assert_eq!(c.catalog, r.catalog.as_deref().or(p.catalog.as_deref()));
            assert_eq!(c.keys_url, r.keys_url.as_deref().or(p.keys_url.as_deref()));
            assert_eq!(c.website, r.website.as_deref().or(p.website.as_deref()));
        }
    }
    assert_eq!(
        list.select("tencent-tokenhub", Some("cn"))
            .unwrap()
            .region
            .unwrap()
            .id,
        "cn"
    );
    assert_eq!(
        list.icon_for_catalog("tencent-tokenhub"),
        Some(list.get("tencent-cloud").unwrap().icon.as_str())
    );
    assert!(list.select("unknown", None).is_err());
    assert!(list.select("volcengine", Some("unknown")).is_err());
    assert!(list.select("azure", None).unwrap().endpoints.chat.is_none());
}

#[test]
fn special_defaults_only_apply_to_the_named_presets() {
    let list = presets();
    let mirror = "https://mirror.invalid/v1";
    for p in &list.presets {
        let id = p.id.as_str();
        assert_eq!(list.project_credentials(id), id == "google-vertex");
        assert_eq!(
            list.anonymous_key(id),
            (id == "opencode-zen").then_some("public")
        );
        let expected = match id {
            "omlx" | "mlx-serve" | "ollama" | "ollama-cloud" | "llamacpp" => Some(mirror),
            "openrouter" | "opencode-zen" => p.decide.as_deref(),
            _ => None,
        };
        assert_eq!(list.default_decision(id, mirror), expected, "{id}");
    }
}

use moepie_core::catalog::{Metadata, Model, best_in_family};
use serde_json::json;

#[test]
fn bundled_snapshot_retains_all_vendors_and_provider_facts() {
    let db = Metadata::bundled().unwrap();
    assert_eq!(db.providers().count(), 326);
    assert_eq!(
        db.providers().map(|p| db.ids(p).count()).sum::<usize>(),
        9796
    );
    let claude = db.provider("anthropic");
    let families: Vec<_> = best_in_family(&claude)
        .into_iter()
        .map(|m| m.id.as_str())
        .collect();
    assert!(families.iter().any(|s| s.starts_with("claude-opus-")));
    assert!(
        claude.windows(2).all(|w| w[0].released > w[1].released
            || w[0].released == w[1].released && w[0].id < w[1].id)
    );
    assert!(db.context("gpt-5.5") >= 2048);
    assert!(db.sees_images("gpt-5.5"));
}

#[test]
fn votes_and_lab_only_models_do_not_leak_prices_or_future_levels() {
    let api = json!({"a":{"models":{
        "x-1":{"name":"First model","family":"x","reasoning":true,"release_date":"2025-01-01","limit":{"context":100000,"input":150000,"output":9000},"reasoning_options":[{"type":"effort","values":["high"]}],"modalities":{"input":["image"]},"canonical_model_id":"x/other-1"},
        "x-3":{"family":"x","reasoning":true,"release_date":"2026-01-01","reasoning_options":[{"type":"effort","values":["max"]}]}}},
        "b":{"models":{"brand/x-1":{"name":"First","reasoning":true,"limit":{"context":300000,"input":101,"output":12000},"release_date":"2025-01-02"}}}});
    let labs = json!({"lab/x-2":{"family":"x","reasoning":true,"release_date":"2025-09-01","limit":{"context":64000},"modalities":{"input":["image/png","text","application/pdf"]},"cost":{"input":20}},"lab/x-1":{"limit":{"context":9000}},"lab/other-1":{"limit":{"context":4000}}});
    let db = Metadata::parse(
        &serde_json::to_vec(&api).unwrap(),
        Some(&serde_json::to_vec(&labs).unwrap()),
    )
    .unwrap();
    let m = db.describe("x-2", "");
    assert_eq!(m.context, 64000);
    assert_eq!(m.efforts, ["high"]);
    assert!(m.cost.is_none());
    assert_eq!(m.inputs.unwrap(), ["image", "text", "pdf"]);
    assert_eq!(db.name("x-1"), "First");
    assert_eq!(db.output("x-1"), 9000);
    assert!(!db.sees_images("x-1"));
    assert_eq!(db.context("x-1"), 100000);
    assert_eq!(db.context("other-1"), 100000);
    assert_eq!(db.released("x-1"), "2025-01-01");
    assert_eq!(db.spelling("x_1"), Some("x-1"));
    assert_eq!(db.context("【relay】 x-1"), 100000);
    assert_eq!(db.context("claude-x-1[1.5m]"), 1_500_000);
    assert_eq!(db.context("edge-x-1:fast"), 100000);
    assert_eq!(db.name("edge-x-1"), "");
    assert_eq!(db.context("x-1[3.0k]"), 3000);
}

#[test]
fn nearest_effort_keeps_vendor_spelling_and_breaks_ties_upward() {
    use moepie_core::catalog::nearest_effort;
    let levels = ["none", "light", "high", "extra_high"].map(String::from);
    for (want, selected) in [
        ("minimal", "light"),
        ("low", "light"),
        ("medium", "high"),
        ("xhigh", "extra_high"),
        ("max", "extra_high"),
        ("odd", "odd"),
        ("none", "none"),
    ] {
        assert_eq!(nearest_effort(want, &levels), selected);
    }
    assert_eq!(nearest_effort("high", &[]), "high");
    assert_eq!(
        nearest_effort("extra_high", &["high".into(), "max".into()]),
        "max"
    );
}
#[test]
fn newest_prefers_list_dates_then_votes_and_keeps_undated_order() {
    let db=Metadata::parse(br#"{"p":{"models":{"x":{"release_date":"2025-01-01"},"y":{"release_date":"2025-02-01"}}}}"#,None).unwrap();
    let models = [
        ("b", "", ""),
        ("a", "", ""),
        ("x", "Alpha", ""),
        ("y", "", "2024"),
        ("z", "A", "2025-01-01"),
    ]
    .map(|(id, name, date)| Model {
        id: id.into(),
        name: name.into(),
        released: date.into(),
        ..Model::default()
    });
    assert_eq!(
        db.newest_first(&models)
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["z", "x", "y", "b", "a"]
    );
}

use std::borrow::Cow;

use moepie_core::catalog::{Model, best_in_family, family_of, same_model};

#[test]
fn equivalent_ids_keep_variants_and_pinned_dates() {
    for (id, want) in [
        (
            "accounts/fireworks/models/DeepSeek_V4p1--Flash-260910",
            "deepseek-v4-1-flash",
        ),
        (" GPT\u{a0}6   Sol ", "gpt-6-sol"),
        ("anthropic/claude-opus-5.5@20260801", "claude-opus-5-5"),
        ("gpt-4o-2024-08-06", "gpt-4o-2024-08-06"),
        ("qwen-2507:batch", "qwen-2507:batch"),
        ("x-19991231", "x-19991231"),
        ("x-231332", "x-231332"),
        ("a.1.2.3", "a.1-2-3"),
    ] {
        assert_eq!(same_model(id), want);
    }
    assert!(matches!(
        same_model("vendor/claude-opus-5-5-20260801"),
        Cow::Borrowed(_)
    ));
}

#[test]
fn versions_do_not_merge_sizes_profiles_or_variants() {
    for (id, name, version, date, preview) in [
        (
            "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
            "us.anthropic.claude-sonnet",
            vec![4, 5, 1, 0],
            "20250929",
            false,
        ),
        ("Qwen/Qwen3.8-27B", "qwen/qwen-27b", vec![3, 8], "", false),
        (
            "gemini-2.5-flash-preview-05-20",
            "gemini-flash",
            vec![2, 5],
            "05-20",
            true,
        ),
        ("gpt-4o-2024-08-06", "gpt-o", vec![4], "2024-08-06", false),
        (
            "qwen3-235b-a22b-instruct-2507",
            "qwen-235b-a22b-instruct",
            vec![3],
            "2507",
            false,
        ),
        (
            "command-r7b-12-2024",
            "command-r7b",
            vec![],
            "12-2024",
            false,
        ),
        ("o4-mini", "o-mini", vec![4], "", false),
        (
            "deepseek-v4-flash:free",
            "deepseek-flash:free",
            vec![4],
            "",
            false,
        ),
        ("llama-8x7b", "llama-8x7b", vec![], "", false),
    ] {
        let f = family_of(id);
        assert_eq!(
            (f.name.as_str(), f.version, f.snapshot.as_str(), f.preview),
            (name, version, date, preview),
            "{id}"
        );
    }
}

#[test]
fn family_winners_keep_their_position_and_first_tie() {
    let models: Vec<_> = [
        "o3",
        "o1-mini",
        "o4",
        "gpt-4o-2024-11-20",
        "gpt-4o",
        "q-3-preview",
        "q-3",
        "q-3-latest",
        "m-2505",
        "m-2508",
        "x-2",
        "x-3-beta",
    ]
    .into_iter()
    .map(|id| Model {
        id: id.into(),
        ..Model::default()
    })
    .collect();
    assert_eq!(
        best_in_family(&models)
            .into_iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["o1-mini", "o4", "gpt-4o", "q-3", "m-2508", "x-3-beta"]
    );
}

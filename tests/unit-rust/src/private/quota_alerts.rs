use super::*;
use crate::quotas::ResetCredits;

fn at(s: &str) -> Timestamp {
    s.parse().unwrap()
}

#[test]
fn reuses_legacy_marks_and_emits_other_due_windows_in_order() {
    let now = at("2026-10-01T09:00:00Z");
    let soon = at("2026-10-02T09:00:00Z");
    let mut marks: Marks = serde_json::from_str(
        r#"{
            "codex|Mixed|w|5 hours|":{
                "at":"2026-10-01T08:00:00Z",
                "until":"2026-10-01T10:00:00Z"
            }
        }"#,
    )
    .unwrap();
    let card = Card {
        provider: "codex".into(),
        name: "Codex".into(),
        user: "Mixed".into(),
        windows: vec![
            Window {
                name: "5 hours".into(),
                used: 90.0,
                reset_secs: 3600,
                ..Window::default()
            },
            Window {
                name: "Over share".into(),
                used: 80.0,
                ..Window::default()
            },
            Window {
                name: "Weekly".into(),
                used: 40.0,
                span: WEEK,
                resets_at: Some(soon),
                ..Window::default()
            },
            Window {
                name: "Mostly used".into(),
                used: 85.0,
                span: WEEK,
                resets_at: Some(soon),
                ..Window::default()
            },
        ],
        balance: "¥5.00".into(),
        resets: Some(ResetCredits {
            count: 2,
            until: Some(soon),
            ..ResetCredits::default()
        }),
        ..Card::default()
    };
    let settings = Thresholds {
        usage_percent: 80,
        balance: 5.0,
        reminder: DAY,
    };

    let alerts = marks.evaluate(std::slice::from_ref(&card), settings, now);
    assert_eq!(alerts.len(), 5);
    assert_eq!(alerts[0].window, "Over share");
    assert_eq!(alerts[1].window, "Mostly used");
    assert_eq!(alerts[2].balance, "¥5.00");
    assert_eq!(alerts[3].kind, "renews");
    assert_eq!(alerts[3].window, "Weekly");
    assert_eq!(alerts[4].kind, "expires");
    assert_eq!(alerts[4].credits, 2);

    let disk = serde_json::to_value(&marks).unwrap();
    assert!(disk["codex|Mixed|b"].get("until").is_none());
    assert_eq!(
        disk["codex|Mixed|r|Weekly|"]["until"],
        serde_json::json!(soon.to_string())
    );
    let mut restored: Marks = serde_json::from_value(disk).unwrap();
    assert_eq!(restored, marks);
    assert!(restored.evaluate(&[card], settings, now).is_empty());
}

#[test]
fn reports_weekly_pool_and_preserves_model_when_its_span_has_no_pool() {
    let now = at("2026-10-01T09:00:00Z");
    let card = Card {
        provider: "antigravity".into(),
        windows: vec![
            Window {
                name: "Gemini model".into(),
                model: "gemini".into(),
                pool: "Gemini".into(),
                used: 90.0,
                ..Window::default()
            },
            Window {
                name: "5 hours".into(),
                pool: "Gemini".into(),
                span: MODEL_SPAN,
                aside: true,
                used: 90.0,
                ..Window::default()
            },
            Window {
                name: "7 days".into(),
                pool: "Gemini".into(),
                span: WEEK,
                aside: true,
                used: 80.0,
                ..Window::default()
            },
            Window {
                name: "Uncovered model".into(),
                model: "other".into(),
                pool: "Other pool".into(),
                used: 95.0,
                ..Window::default()
            },
        ],
        ..Card::default()
    };
    let alerts = Marks::default().evaluate(
        &[card],
        Thresholds {
            usage_percent: 80,
            ..Thresholds::default()
        },
        now,
    );
    let names: Vec<_> = alerts.iter().map(|alert| alert.window.as_str()).collect();
    assert_eq!(names, ["Gemini · 7 days", "Uncovered model"]);
}

#[test]
fn unread_cards_keep_marks_and_missing_cards_age_out() {
    let before = at("2026-08-01T09:00:00Z");
    let now = at("2026-10-01T09:00:00Z");
    let mut marks: Marks = serde_json::from_str(
        r#"{
            "p|u|w|Week|":{"at":"2026-08-01T09:00:00Z"},
            "p|u|c":{"at":"2026-08-01T09:00:00Z"}
        }"#,
    )
    .unwrap();
    let original = marks.clone();
    let stale = Card {
        provider: "p".into(),
        user: "u".into(),
        as_of: Some(before),
        ..Card::default()
    };

    assert!(
        marks
            .evaluate(&[stale], Thresholds::default(), now)
            .is_empty()
    );
    assert_eq!(marks, original);
    assert!(marks.evaluate(&[], Thresholds::default(), now).is_empty());
    assert_eq!(marks, Marks::default());
}

#[test]
fn a_new_run_or_recovery_rearms_the_corresponding_alert() {
    let now = at("2026-10-01T09:00:00Z");
    let mut marks = Marks::default();
    let mut card = Card {
        provider: "p".into(),
        balance: "5".into(),
        windows: vec![Window {
            name: "Window".into(),
            used: 90.0,
            reset_secs: 3600,
            ..Window::default()
        }],
        ..Card::default()
    };
    let settings = Thresholds {
        usage_percent: 80,
        balance: 5.0,
        ..Thresholds::default()
    };
    assert_eq!(
        marks
            .evaluate(std::slice::from_ref(&card), settings, now)
            .len(),
        2
    );

    card.windows[0].reset_secs += 599;
    assert!(
        marks
            .evaluate(std::slice::from_ref(&card), settings, now)
            .is_empty()
    );
    card.windows[0].reset_secs += 1;
    assert_eq!(
        marks
            .evaluate(std::slice::from_ref(&card), settings, now)
            .len(),
        1
    );

    card.windows[0].used = 79.0;
    card.balance = "5.01".into();
    assert!(
        marks
            .evaluate(std::slice::from_ref(&card), settings, now)
            .is_empty()
    );
    assert_eq!(marks, Marks::default());

    card.windows[0].used = 80.0;
    card.balance = "¥1".into();
    assert_eq!(marks.evaluate(&[card], settings, now).len(), 2);
}

#[test]
fn reads_legacy_balance_notation() {
    for (text, want) in [
        ("$12.34", 12.34),
        ("¥1,024.50", 1024.5),
        ("CNY 8", 8.0),
        ("12.3k credits", 12300.0),
        ("$-3.20", -3.2),
        ("2M tokens", 2e6),
    ] {
        assert_eq!(balance_number(text), Some(want), "{text}");
    }
    for text in ["45%", "", "unlimited"] {
        assert_eq!(balance_number(text), None, "{text}");
    }
    assert_eq!(balance_number(&format!("9{}M", "0".repeat(305))), None);
}

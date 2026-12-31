use super::*;

fn at(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn credits(name: &str, display: &str) -> Window {
    Window {
        name: name.into(),
        display: display.into(),
        ..Window::default()
    }
}

#[test]
fn projects_and_moves_legacy_workbuddy_on_the_local_day() {
    let mut book: Book = serde_json::from_str(
        r#"{
            "workbuddy|mixed": {
                "since":"2026-09-20",
                "last":{"used":130.25,"total":5600,"at":"2026-10-01T23:00:00+08:00"},
                "days":{"2026-09-20":12.5,"2026-10-01":30.25}
            }
        }"#,
    )
    .unwrap();
    let zone = TimeZone::fixed(jiff::tz::Offset::constant(8));
    let now = at("2026-10-01T18:00:00Z");
    let mut card = Card {
        provider: "workbuddy".into(),
        user: "Mixed".into(),
        windows: vec![credits("Credits", "130.25 / 5600")],
        ..Card::default()
    };

    book.project(&mut card, "a", now, &zone);
    assert_eq!(card.daily.as_ref().unwrap().since, "2026-09-20");
    assert_eq!(card.daily.as_ref().unwrap().days.len(), 2);

    card.windows[0].display = "140.256 / 5700".into();
    card.as_of = Some(now);
    assert!(!book.record(&card, "a", now, &zone));
    card.as_of = None;
    assert!(book.record(&card, "a", now, &zone));
    assert!(!book.record(&card, "a", now, &zone));

    let disk = serde_json::to_value(&book).unwrap();
    assert!(disk.get("workbuddy|mixed").is_none());
    let key = "workbuddy|mixed|Credits";
    assert_eq!(disk[key]["last"]["at"], serde_json::json!(now.to_string()));
    let loaded: Book = serde_json::from_value(disk).unwrap();
    loaded.project(&mut card, "a", now, &zone);
    let days = &card.daily.unwrap().days;
    assert_eq!(days[2].day, "2026-10-02");
    assert_eq!(days[2].used, 10.01);
}

#[test]
fn chooses_credit_shapes_and_the_longer_window_per_unit() {
    let now = at("2026-10-02T12:00:00Z");
    let mut short = credits("5 hours", "1.5e+06 / 2e+06 credits");
    short.span = Duration::from_secs(5 * 3600);
    let mut week = credits("Week", "1.2万 / 3万 积分 · 300 即将过期");
    week.span = Duration::from_secs(7 * 24 * 3600);
    let mut breakdown = credits("Aside credits", "1 / 2");
    breakdown.aside = true;
    let card = Card {
        provider: "demo".into(),
        user: "u".into(),
        windows: vec![
            short,
            week,
            credits("Week", "10 / 20 credits"),
            breakdown,
            credits("Wallet", "$12.34 / $50.00"),
            credits("Credits", "10 / 20 tokens"),
            credits("Share credits", "10%"),
        ],
        ..Card::default()
    };

    let mut book = Book::default();
    assert!(book.record(&card, "a", now, &TimeZone::UTC));
    let disk = serde_json::to_value(book).unwrap();
    assert_eq!(disk.as_object().unwrap().len(), 2);
    assert_eq!(
        disk["demo|u|Week"]["last"]["used"],
        serde_json::json!(12000.0)
    );
    assert_eq!(
        disk["demo|u|Wallet"]["last"]["used"],
        serde_json::json!(12.34)
    );
}

#[test]
fn resets_baseline_without_spend_and_applies_both_retention_boundaries() {
    let mut book: Book = serde_json::from_str(
        r#"{"p|u|Credits":{
            "since":"2025-01-01",
            "last":{"used":50,"total":100,"at":"2026-10-01T00:00:00Z"},
            "days":{"2025-08-27":1,"2025-08-28":2,"2026-06-03":3,"2026-06-04":4}
        }}"#,
    )
    .unwrap();
    let now = at("2026-10-02T12:00:00Z");
    let mut card = Card {
        provider: "p".into(),
        user: "u".into(),
        windows: vec![credits("Credits", "50 / 200")],
        ..Card::default()
    };
    let zone = &TimeZone::UTC;

    assert!(book.record(&card, "a", now, zone));
    card.windows[0].display = "2 / 200".into();
    assert!(book.record(&card, "a", now, zone));
    card.windows[0].display = "5 / 200".into();
    assert!(book.record(&card, "a", now, zone));

    let disk = serde_json::to_value(&book).unwrap();
    let days = &disk["p|u|Credits"]["days"];
    assert!(days.get("2025-08-27").is_none());
    assert_eq!(days["2025-08-28"], serde_json::json!(2.0));

    card.error = "unavailable".into();
    book.project(&mut card, "a", now, zone);
    let history = card.daily.unwrap();
    assert_eq!(history.since, "2025-01-01");
    assert_eq!(history.days.len(), 2);
    assert_eq!(history.days[0].day, "2026-06-04");
    assert_eq!(history.days[1].day, "2026-10-02");
    assert_eq!(history.days[1].used, 3.0);
}

use super::*;
use moepie_core::quotas::SeatCard;

#[tokio::test]
async fn f1b_seat_dedup_persists_across_read_failure_and_ends_on_conflicting_reset() {
    let h = home(GatewaySettings::default());
    let now: Timestamp = "2030-01-01T00:00:00Z".parse().unwrap();
    let at = |s| now.checked_add(Duration::from_secs(s)).unwrap();
    let window = |s| Window {
        name: "5 hours".into(),
        span: Duration::from_secs(5 * 3600),
        resets_at: Some(at(s)),
        ..Window::default()
    };
    let mut subscription = Card {
        provider: "zcode".into(),
        user: "Synthetic".into(),
        kind: "subscription".into(),
        windows: vec![window(8600)],
        named: true,
        ..Card::default()
    };
    let mut plan = Card {
        provider: "glm".into(),
        name: "GLM plan".into(),
        kind: "plan".into(),
        windows: vec![window(8600)],
        ..Card::default()
    };
    let reconcile = |store: &Store, plan: &mut Card, subscription: &mut Card| {
        store.reconcile_seats(&mut [
            SeatCard {
                card: plan,
                legacy_user: "test…1234",
                glm: true,
            },
            SeatCard {
                card: subscription,
                legacy_user: "Synthetic",
                glm: false,
            },
        ])
    };
    let store = Store::open(h.home(), now).await.unwrap();
    assert!(
        reconcile(&store, &mut plan, &mut subscription).contains(&0),
        "same reset deduplicates GLM plan"
    );
    assert_eq!(subscription.seat, "GLM plan");
    store.shutdown().await.unwrap();
    let raw: Value = serde_json::from_slice(&fs::read(h.path("seats.json")).unwrap()).unwrap();
    assert_eq!(
        raw["glm/test…1234"],
        json!({"provider":"zcode","user":"synthetic"})
    );
    let store = Store::open(h.home(), now).await.unwrap();
    plan.error = "fixture unavailable".into();
    subscription.seat.clear();
    assert!(reconcile(&store, &mut plan, &mut subscription).contains(&0));
    assert!(!subscription.seat.contains('…'));
    plan.error.clear();
    plan.windows = vec![window(8700)];
    subscription.seat.clear();
    assert!(reconcile(&store, &mut plan, &mut subscription).is_empty());
    assert!(subscription.seat.is_empty());
    store.shutdown().await.unwrap();
    let raw: Value = serde_json::from_slice(&fs::read(h.path("seats.json")).unwrap()).unwrap();
    assert_eq!(raw, json!({}));
}

//! Keep the legacy daily book separate from the last quota card.
use super::*;
use moepie_core::{accounts::AccountKey, quotas::SeatRead};

const FILE: &str = "credits-daily.json";
fn when(n: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + n).unwrap()
}
fn read(h: &TestSandbox) -> Value {
    serde_json::from_slice(&fs::read(h.path(FILE)).unwrap()).unwrap()
}
fn put(store: &Store, user: &str, at: i64, amount: f64, flags: (bool, bool)) {
    let now = when(at);
    store.observe_seat(
        &AccountKey {
            provider: "pool".into(),
            id: user.into(),
        },
        Card {
            provider: "pool".into(),
            user: user.into(),
            windows: vec![Window {
                name: "Credits".into(),
                amount,
                limit: 100.,
                ..Window::default()
            }],
            ..Card::default()
        },
        flags.0,
        SeatRead {
            attempt: store.begin_read(2),
            now,
            allow_legacy: flags.1,
        },
    );
}

#[tokio::test]
async fn f1c_daily_only_accepted_unique_fresh_seats_count_and_two_stores_merge() {
    let h = home(GatewaySettings::default());
    let first = Store::open(h.home(), when(0)).await.unwrap();
    let second = Store::open(h.home(), when(0)).await.unwrap();
    put(&first, "North", 0, 40., (true, true));
    put(&first, "North", 1, 80., (false, true));
    put(&first, "North", 2, 9., (true, false));
    put(&first, "North", 3, 45., (true, true));
    put(&first, "North", 4, 2., (true, true));
    put(&first, "North", 5, 3.125, (true, true));
    first.shutdown().await.unwrap();
    put(&second, "North", 1, 1., (true, true));
    put(&second, "South", 1, 10., (true, true));
    second.shutdown().await.unwrap();
    let stored = read(&h);
    assert_eq!(stored["pool|south|Credits"]["last"]["used"], 10.0);
    let north = &stored["pool|north|Credits"];
    assert_eq!(north["last"]["used"], 3.125);
    assert_eq!(
        north["days"].as_object().unwrap().values().next().unwrap(),
        6.13
    );
}

#[tokio::test]
async fn f1c_daily_broken_book_is_preserved_before_recovery() {
    for broken in ["null", "[]", "{broken"] {
        let h = home(GatewaySettings::default());
        fs::write(h.path(FILE), broken).unwrap();
        let store = Store::open(h.home(), when(0)).await.unwrap();
        put(&store, "North", 1, 1., (true, true));
        store.shutdown().await.unwrap();
        let backups: Vec<_> = fs::read_dir(h.home())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("credits-daily.json.bad-")
            })
            .collect();
        assert_eq!(backups.len(), 1, "{broken}");
        assert_eq!(fs::read_to_string(backups[0].path()).unwrap(), broken);
        assert_eq!(read(&h)["pool|north|Credits"]["last"]["used"], 1.0);
    }
}

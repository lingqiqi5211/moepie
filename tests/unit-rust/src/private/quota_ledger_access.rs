use super::*;
use crate::plan::Account;
use moepie_core::{
    providers::{GatewayConfig, ProviderSettings},
    quotas::{Window, windows::Ledger},
    usage::{self, Record},
};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct CountingLedger(AtomicUsize);

impl Ledger for CountingLedger {
    fn scan(
        &self,
        from: Timestamp,
        through: Timestamp,
        _: &mut dyn FnMut(Timestamp, Record),
    ) -> Result<Option<Timestamp>, usage::Error> {
        assert!(from < through);
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(None)
    }
}

// The HTTP response strips totals a second time. Check the scan itself with a
// ledger present, even for a caller who can see this subscription's quota.
#[test]
fn held_reports_never_scan_the_usage_ledger() {
    let now = "2026-12-01T10:00:00Z".parse().unwrap();
    let mut config = GatewayConfig::default();
    let mut pool = ProviderSettings::new("pool");
    pool.enabled = true;
    pool.account_only = true;
    config.providers.providers.push(pool);
    let frame = Frame::explicit(config);
    let mut accounts = Readings::default();
    accounts.accounts.insert(
        "pool".into(),
        vec![Account {
            id: "seat".into(),
            user: "North".into(),
            ..Account::default()
        }],
    );
    let store = Store::default();
    store.observe(
        "north",
        Card {
            provider: "pool".into(),
            user: "North".into(),
            windows: vec![Window {
                name: "5 hours".into(),
                used: 25.0,
                resets_at: Some("2026-12-01T14:00:00Z".parse().unwrap()),
                ..Window::default()
            }],
            ..Card::default()
        },
        now,
    );
    let ledger = CountingLedger::default();
    let mut source = Cached {
        frame: &frame,
        accounts: &accounts,
        store: &store,
        ledger: Some(&ledger),
        now,
        peers: &[],
        unrestricted: true,
        pending: RefCell::default(),
    };
    for (unrestricted, query, scans) in [
        (true, Read::Live, 1),
        (false, Read::Live, 0),
        (false, Read::Kept, 0),
        (true, Read::Cards, 0),
        (true, Read::Kept, 1),
    ] {
        source.unrestricted = unrestricted;
        let cards = source.read(query);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["windows"][0]["used"], 25.0);
        assert_eq!(ledger.0.swap(0, Ordering::Relaxed), scans);
    }
}

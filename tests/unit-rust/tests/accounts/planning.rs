use super::*;
use moepie_core::{
    accounts::in_use,
    allowance::{Allowance, Limit},
    clock::TimeZone,
    gateway_settings::Inputs,
    outage::RestTable,
    routes::{Planning, Scheduler, Skip},
};
use moepie_gateway::{
    live::{Generation, Subscriptions},
    plan::{self, Directory, NoRoute, Plan, PlanError, Query, Readings, View},
};
use moepie_protocol::Protocol;
use moepie_server::live::Runtime;

#[test]
fn snapshot_reuse_stops_at_deadlines_edits_and_provider_changes() {
    let (home, store) = fixture();
    let p = providers();
    let first = store.snapshot(&p, NOW).unwrap();
    store.reload(NOW).unwrap();
    assert!(Arc::ptr_eq(&first, &store.snapshot(&p, later()).unwrap()));
    assert!(!Arc::ptr_eq(
        &first,
        &store.snapshot(&providers(), NOW).unwrap()
    ));
    store
        .edit(set("a", Setting::OffUntil(later())), NOW)
        .unwrap();
    let off = store.snapshot(&p, NOW).unwrap();
    assert_eq!(off.next_change, Some(later()));
    assert!(first.accounts["pool"][0].enabled());
    assert!(!off.accounts["pool"][0].enabled());
    assert!(Arc::ptr_eq(
        &off,
        &store
            .snapshot(&p, Timestamp::from_second(89).unwrap())
            .unwrap()
    ));
    let on = store.snapshot(&p, later()).unwrap();
    assert!(!Arc::ptr_eq(&off, &on));
    assert!(on.accounts["pool"][0].enabled());
    assert_eq!(on.next_change, None);
    assert_eq!(on.accounts["pool"][0].login.off_until, None);
    store.edit(set("b", Setting::Off), later()).unwrap();
    let disk: Value = serde_json::from_slice(&fs::read(home.path("logins.json")).unwrap()).unwrap();
    assert_eq!(disk[0]["on"], true);
    assert!(disk[0].get("offUntil").is_none());
    fs::write(
        home.path("logins.json"),
        r#"[{"agent":"pool","user":"x","offUntil":"bad"}]"#,
    )
    .unwrap();
    store.reload(NOW).unwrap();
    assert!(store.snapshot(&p, NOW).unwrap().accounts["pool"][0].enabled());
}

#[test]
fn manual_edits_cancel_the_deadline_and_expired_stops_enable_immediately() {
    let (_home, store) = fixture();
    let p = providers();
    for setting in [Setting::Off, Setting::On, Setting::OffUntil(NOW)] {
        let enabled = !matches!(setting, Setting::Off);
        store
            .edit(set("a", Setting::OffUntil(later())), NOW)
            .unwrap();
        store.edit(set("a", setting), NOW).unwrap();
        let snapshot = store.snapshot(&p, NOW).unwrap();
        assert_eq!(snapshot.next_change, None);
        assert_eq!(snapshot.accounts["pool"][0].enabled(), enabled);
        assert_eq!(
            store.snapshot(&p, later()).unwrap().accounts["pool"][0].enabled(),
            enabled
        );
    }
}

#[test]
fn ordering_and_provider_preferences_round_trip_without_mutating_old_generations() {
    let (home, store) = fixture();
    let file = ProviderFile::create(&home.path("v2/providers.json")).unwrap();
    let mut p = provider();
    p.accounts
        .insert("defaultMode".into(), to_raw_value("direct").unwrap());
    p.accounts.insert(
        "accountNames".into(),
        to_raw_value(&json!({"south":"Other"})).unwrap(),
    );
    let old = file.insert(p).unwrap();
    let order = |ids: &[&str]| Edit::Order {
        provider: "pool".into(),
        ids: ids.iter().map(|s| s.to_string()).collect(),
    };
    for ids in [&["a"][..], &["a", "a"], &["a", "unknown"]] {
        assert_eq!(store.edit(order(ids), NOW), Err(Error::Conflict));
    }
    store.edit(set("b", Setting::Off), NOW).unwrap();
    assert_eq!(
        store.edit(order(&["b", "a"]), NOW),
        Err(Error::InvalidSetting)
    );
    store.edit(set("b", Setting::On), NOW).unwrap();
    store.edit(order(&["b", "a"]), NOW).unwrap();
    let window = |percent| Setting::WindowCap {
        window: " Week ".into(),
        percent,
    };
    for setting in [
        Setting::Weight(1001),
        Setting::Weight(-1),
        Setting::Cap(100),
        window(101),
        Setting::Name("长".repeat(65)),
    ] {
        assert_eq!(
            store.edit(set("a", setting), NOW),
            Err(Error::InvalidSetting)
        );
    }
    let notifications = store.subscribe();
    for setting in [
        Setting::Name(" Work\n \u{7} One ".into()),
        Setting::Weight(1000),
        Setting::Cap(85),
        window(100),
        Setting::Mode(Some(Mode::Acp)),
        Setting::Models(vec![" x ".into(), "x".into(), "".into(), "y".into()]),
    ] {
        store.edit(set("a", setting), NOW).unwrap();
    }
    assert!(notifications.has_changed().unwrap());
    assert_eq!(
        store.snapshot(&old, NOW).unwrap().accounts["pool"][1].label,
        "North"
    );
    let now = store.snapshot(&file.reload().unwrap(), NOW).unwrap();
    let rows = &now.accounts["pool"];
    assert_eq!(
        (rows[0].label.as_str(), rows[0].mode),
        ("Other", Mode::Switch)
    );
    let a = &rows[1];
    assert_eq!(
        (&a.login.key, a.label.as_str(), a.weight, a.mode),
        (&key("a"), "Work One", 1000, Mode::Acp)
    );
    assert_eq!((a.caps.percent, a.caps.windows["week"]), (85, 100));
    assert_eq!(a.models.as_ref().unwrap(), &["x", "y"]);
    for setting in [
        Setting::Weight(1),
        Setting::Name(String::new()),
        Setting::Cap(0),
        window(0),
        Setting::Models(vec![]),
        Setting::Mode(None),
    ] {
        store.edit(set("a", setting), NOW).unwrap();
    }
    let latest = store.snapshot(&file.reload().unwrap(), NOW).unwrap();
    let a = &latest.accounts["pool"][1];
    assert_eq!(
        (a.weight, a.mode, a.label.as_str()),
        (1, Mode::Switch, "North")
    );
    assert!(a.models.is_none() && a.caps.windows.is_empty() && a.caps.percent == 0);
}

struct Active;
impl Source for Active {
    fn provider(&self) -> &str {
        "pool"
    }
    fn agent(&self) -> &str {
        "pool"
    }
    fn logins(&self, rows: &[SavedLogin], _: Timestamp) -> Result<Vec<Login>, Error> {
        Ok(rows
            .iter()
            .map(|row| {
                let mut login = row.login.clone();
                login.active = login.key.id == "a";
                login.own = login.active;
                login.listed = Some(vec!["model".into()]);
                login.expires = Some(later());
                login
            })
            .collect())
    }
}

#[test]
fn active_pause_and_known_room_are_evaluated_without_holding_the_store_lock() {
    let (home, _) = fixture();
    let store = Library::new(home.home(), clock(), vec![Arc::new(Active)]).unwrap();
    store.reload(NOW).unwrap();
    let p = providers();
    let first = store.snapshot(&p, NOW).unwrap();
    let rows = &first.accounts["pool"];
    assert_eq!(first.next_change, Some(later()));
    assert_eq!(in_use(rows, |_| None).unwrap().login.key, key("a"));
    assert_eq!(in_use(rows, |_| Some(false)).unwrap().login.key, key("a"));
    assert_eq!(
        in_use(rows, |k| {
            if k.id == "a" {
                store
                    .edit(set("a", Setting::OffUntil(later())), NOW)
                    .unwrap();
            }
            Some(k.id == "b")
        })
        .unwrap()
        .login
        .key,
        key("b")
    );
    let paused = store.snapshot(&p, NOW).unwrap();
    assert!(paused.accounts["pool"][0].login.paused);
    assert_eq!(
        in_use(&paused.accounts["pool"], |_| None)
            .unwrap()
            .login
            .key,
        key("b")
    );
    assert!(
        !store.snapshot(&p, later()).unwrap().accounts["pool"][0]
            .login
            .paused
    );
    store.edit(set("b", Setting::Off), NOW).unwrap();
    assert!(store.snapshot(&p, NOW).unwrap().accounts["pool"][0].enabled());
    assert_eq!(
        store.edit(set("a", Setting::Off), NOW),
        Err(Error::InvalidSetting)
    );
}

#[test]
fn active_pause_is_recomputed_after_the_spare_wakes_and_clock_rewinds() {
    let (home, _) = fixture();
    let store = Library::new(home.home(), clock(), vec![Arc::new(Active)]).unwrap();
    let ps = providers();
    let original = json!([{"agent":"pool","user":"North","id":"a","paused":true},
        {"agent":"pool","user":"South","id":"b","offUntil":later().to_string()}])
    .to_string();
    fs::write(home.path("logins.json"), &original).unwrap();
    store.reload(NOW).unwrap();
    for (now, paused) in [(NOW, false), (later(), true), (NOW, false)] {
        let snapshot = store.snapshot(&ps, now).unwrap();
        let rows = &snapshot.accounts["pool"];
        assert_eq!(rows[0].login.paused, paused);
        assert_eq!(rows[0].enabled(), !paused);
        assert_eq!(rows[1].enabled(), paused);
    }
    assert_eq!(
        fs::read_to_string(home.path("logins.json")).unwrap(),
        original
    );
}

pub(super) fn route(g: &Generation, readings: &Readings, pin: &str) -> Result<Plan, NoRoute> {
    route_model(g, readings, pin, "pool/model")
}

pub(super) fn route_model(
    g: &Generation,
    readings: &Readings,
    pin: &str,
    model: &str,
) -> Result<Plan, NoRoute> {
    let view = View {
        planning: Planning {
            now: NOW,
            rests: &RestTable::default(),
            defaults: &g.settings.group_defaults(),
            prices: None,
            mode: moepie_core::routes::Mode::Peek,
        },
        directory: &Directory::new(g),
        zone: &TimeZone::UTC,
        readings,
        identity: None,
        session: None,
        facts: Default::default(),
        turns: Default::default(),
    };
    let query = Query {
        model,
        protocol: Protocol::Chat,
        pin,
        request: None,
    };
    plan::plan(g, &mut Scheduler::default(), &view, &query).map_err(|e| match e {
        PlanError::Refused(e) => e,
        PlanError::Need(_) => panic!("unexpected classifier"),
    })
}

#[test]
fn runtime_rebuilds_membership_after_local_insert() {
    let home = TestSandbox::new();
    Inputs::initialize(home.home(), Default::default()).unwrap();
    ProviderFile::open(&home.path("v2/providers.json"))
        .unwrap()
        .insert(provider())
        .unwrap();
    let runtime = Runtime::open(home.home(), clock()).unwrap();
    let start = runtime.pin();
    let store = start.accounts.as_ref().unwrap();
    let row = to_raw_value(&json!({"agent":"pool","user":"First","id":"a","on":true})).unwrap();
    store
        .saved("pool")
        .unwrap()
        .save(
            &[Replacement {
                previous: None,
                record: &row,
                state: None,
            }],
            NOW,
        )
        .unwrap();
    assert!(runtime.poll().unwrap());
    let current = runtime.pin();
    let host = Subscriptions::new(current.accounts.as_ref().unwrap().clone());
    let view = host.read(&current.generation, NOW).unwrap();
    assert_eq!(
        route(&current.generation, &view, "").unwrap().order[0]
            .row
            .key,
        "pool@a"
    );
    assert!(!runtime.poll().unwrap());
}

#[test]
fn runtime_distinguishes_missing_disabled_and_capped_pools() {
    let home = TestSandbox::new();
    Inputs::initialize(home.home(), Default::default()).unwrap();
    let mut p = provider();
    p.billing.insert(
        "accountCaps".into(),
        to_raw_value(&json!({"north":75,"south":75})).unwrap(),
    );
    ProviderFile::open(&home.path("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
    let runtime = Runtime::open(home.home(), clock()).unwrap();
    let read = |f: &moepie_server::live::Frame| {
        let host = Subscriptions::new(f.accounts.as_ref().unwrap().clone());
        let readings = host.read(&f.generation, NOW).unwrap();
        let second = host.read(&f.generation, NOW).unwrap();
        assert!(std::ptr::eq(&*readings.accounts, &*second.accounts));
        readings
    };
    let empty = runtime.pin();
    let initial = read(&empty);
    assert!(initial.accounts["pool"].is_empty());
    let missing = route(&empty.generation, &initial, "").err().unwrap();
    assert!(missing.left.is_empty());
    fs::write(home.path("logins.json"), TWO.replace("true", "false")).unwrap();
    assert!(runtime.poll().unwrap());
    let off = runtime.pin();
    let disabled = route(&off.generation, &read(&off), "").err().unwrap();
    assert_ne!(missing.message, disabled.message);
    assert_eq!(
        disabled.left.iter().map(|l| l.reason).collect::<Vec<_>>(),
        [Skip::Disabled; 2]
    );
    fs::write(home.path("logins.json"), TWO).unwrap();
    assert!(runtime.poll().unwrap());
    assert!(!runtime.poll().unwrap());
    let ready = runtime.pin();
    let mut readings = read(&ready);
    for pin in ["pool@b", "South"] {
        assert_eq!(
            route(&ready.generation, &readings, pin).unwrap().order[0]
                .row
                .key,
            "pool@b"
        );
    }
    for id in ["pool@a", "pool@b"] {
        readings.allowances.insert(
            id.into(),
            Allowance {
                limits: vec![Limit {
                    name: "Week".into(),
                    used: 80.,
                    resets: Some(later()),
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
    }
    let capped = route(&ready.generation, &readings, "").err().unwrap();
    assert_eq!(capped.status, 429);
    assert!(capped.message.contains("75% cap"));
    assert_eq!(
        capped.left.iter().map(|l| l.reason).collect::<Vec<_>>(),
        [Skip::Capped; 2]
    );
    assert!(read(&off).accounts["pool"][0].disabled);
    fs::write(home.path("settings.json"), r#"{"noAccountDiscovery":true}"#).unwrap();
    assert!(runtime.poll().unwrap());
    assert!(read(&runtime.pin()).accounts.is_empty());
}

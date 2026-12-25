use jiff::Timestamp;
use moepie_core::allowance::*;
use std::time::Duration;
fn hour(n: i64) -> Timestamp {
    Timestamp::from_second(1700000000 + n * 3600).unwrap()
}
fn limit(used: f64, h: u64, end: i64) -> Limit {
    Limit {
        used,
        span: Duration::from_secs(h * 3600),
        resets: Some(hour(end)),
        amount: used,
        of: 100.,
        unit: "calls".into(),
        ..Limit::default()
    }
}
#[test]
fn window_math() {
    let mut a = Allowance {
        limits: vec![limit(99., 5, 0), limit(40., 168, 72), limit(40., 720, 200)],
        ..Default::default()
    };
    let now = hour(0);
    a.limits[2].of = 300.;
    a.limits[2].amount = 120.;
    assert_eq!(
        a.for_model("m", now),
        (40., vec![Some(hour(200)), Some(hour(72)), None])
    );
    assert_eq!(a.fullest("m", now), Some(hour(200)));
    assert_eq!(a.count("m", now), (40., 100., "calls"));
    assert_eq!(a.full("m", 40., now), Some(hour(200)));
    assert_eq!(a.full("m", 41., now), None);
    assert_eq!(
        a.renewal("m", now),
        vec![Some(hour(200)), Some(hour(72)), Some(hour(5))]
    );
    assert_eq!(a.unreached("m", now), 1);
    a.limits[2].unit = "tokens".into();
    assert_eq!(a.unreached("m", now), 0);
    a.limits[2].unit = "calls".into();
    a.limits[2].used = 100.;
    assert!(a.week_used_up(now));
    assert_eq!(a.unreached("m", now), 0);
    a.limits[2].model = "pro".into();
    assert!(!a.week_used_up(now));
    assert_eq!(a.for_model("basic", now).0, 40.);
    assert_eq!(a.for_model("PRO", now).0, 100.);
    assert_eq!(a.count("m", hour(73)), (0., 100., "calls"));
}
#[test]
fn pace_and_restart() {
    let now = hour(0);
    let mut a = Allowance::default();
    assert_eq!(a.pace("m", now), (FRESH_PACE, None));
    a.limits.push(limit(80., 5, 2));
    assert_eq!(a.pace("m", now), (10., Some(hour(2))));
    a.limits[0].partial = true;
    assert_eq!(a.pace("m", now), (20. / 168., None));
    a.limits.push(limit(50., 168, 100));
    assert_eq!(a.pace("m", now), (0.5, Some(hour(100))));
    a.reset_runs_out = Some(hour(11));
    a.reset_lead = Duration::from_secs(3600);
    assert_eq!(a.restarts(now), Some(hour(10)));
    assert_eq!(a.pace("m", now), (5., Some(hour(10))));
    a.limits[1].used = 100.;
    assert_eq!(a.restarts(now), Some(now));
    a.limits[1].resets = None;
    assert_eq!(a.restarts(now), Some(now));
    assert_eq!(a.renewal("m", now), vec![Some(now); 2]);
    assert_eq!(a.restarts(hour(11)), None);
}
#[test]
fn pools_and_balances() {
    let now = hour(0);
    let window = |id: &str, b: f64| Window {
        family: true,
        reset_secs: 7200,
        limit: Limit {
            model: id.into(),
            balance: Some(b),
            unit: "usd".into(),
            credits: true,
            runs_out: Some(hour(1)),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut a = Allowance::from_windows(
        vec![
            window("x-high", 3.),
            window("x-low", 0.),
            Window {
                text: true,
                ..Default::default()
            },
            Window {
                aside: true,
                ..Default::default()
            },
        ],
        now,
    );
    assert_eq!(a.limits.len(), 2);
    assert!(a.on_credits());
    assert_eq!(a.left("X"), Some((0., "usd")));
    assert_eq!(a.lapse("x-high", now), Some(hour(1)));
    assert_eq!(a.lapse("x", hour(1)), None);
    assert_eq!(a.left("xx"), None);
    assert_eq!(a.full("x-high", 98., now), Some(hour(2)));
    assert!(a.pooled("other", 98., now));
    a.limits.push(limit(90., 168, 100));
    assert!(a.pooled("x", 98., now));
    assert!(!a.pooled("x", 98., hour(2)));
    a.limits[2].used = 98.;
    assert!(!a.pooled("x", 98., now));
    assert!(a.pooled("x", 100., now));
}

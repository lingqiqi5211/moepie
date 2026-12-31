use super::*;
use crate::{clock::Timestamp, quotas::Point};
use std::time::Duration;

fn at(seconds: i64) -> Timestamp {
    Timestamp::from_second(seconds).unwrap()
}

fn series(left: &[f64], costs: &[f64]) -> (Vec<Point>, Vec<Call>) {
    let points = left
        .iter()
        .enumerate()
        .map(|(index, &left)| Point {
            at: at(index as i64 * 3600),
            left,
            start: None,
            resets_at: Some(at(30 * 86400)),
            limit: 0.0,
        })
        .collect();
    let calls = costs
        .iter()
        .enumerate()
        .filter(|&(_, &cost)| cost > 0.0)
        .map(|(index, &cost)| Call {
            at: at(index as i64 * 3600 + 1800),
            elapsed: Duration::from_secs(60),
            model: "a".into(),
            tokens: 100_000,
            cache_read: 0,
            cache_write: 0,
            cost: Some(cost),
            direct: false,
            success: true,
        })
        .collect();
    (points, calls)
}

#[test]
fn spend_excludes_both_credit_grants() {
    let balances = [
        3700.0, 3500.0, 3300.0, 3900.0, 3700.0, 3500.0, 3800.0, 3600.0, 3400.0,
    ];
    let (mut points, calls) = series(&balances, &[2.0, 2.0, 2.0, 2.0, 2.0, 0.0, 2.0, 2.0]);
    for (index, point) in points.iter_mut().enumerate() {
        point.resets_at = None;
        point.limit = if index < 3 { 3900.0 } else { 4200.0 };
        point.left = 100.0 * point.left / point.limit;
    }
    let window = crate::quotas::Window::default();
    let points = spend::cycle(&points, &window, at(8 * 3600));
    let got = spend::estimate(points, &calls, Some(at(-3600))).unwrap();
    assert!((got.cost - 42.0).abs() < 1e-9);
    assert_eq!((got.readings, got.calls, got.outside), (9, 6, 0.0));
}

#[test]
fn spend_restarts_at_the_rate_change() {
    let (points, calls) = series(
        &[100.0, 90.0, 80.0, 70.0, 60.0, 55.0, 50.0, 45.0, 40.0],
        &[1.0, 1.0, 1.0, 1.0, 4.0, 4.0, 4.0, 4.0],
    );
    let got = spend::estimate(&points, &calls, Some(at(-3600))).unwrap();
    assert_eq!(got.since, Some(at(4 * 3600)));
    assert_eq!(
        (got.cost, got.used, got.readings, got.calls),
        (80.0, 20.0, 5, 4)
    );
}

#[test]
fn outside_requires_prices_for_overlap_without_idle_evidence() {
    let (points, mut calls) = series(
        &[100.0, 95.0, 90.0, 85.0, 80.0, 75.0, 70.0],
        &[0.2, 0.2, 0.2, 3.0, 3.0, 3.0],
    );
    assert_eq!(
        outside::deduction(&points, &calls, 30.0),
        Some((14.0, true))
    );
    assert_eq!(outside::deduction(&points, &calls, 18.9), None);

    calls[0].cost = None;
    assert_eq!(
        outside::deduction(&points, &calls, 30.0),
        Some((0.0, false))
    );
}

#[test]
fn outside_leaves_a_rolling_deadline_alone() {
    let (mut points, calls) = series(&[100.0, 98.0, 96.0, 94.0, 92.0], &[1.0]);
    assert_eq!(outside::deduction(&points, &calls, 8.0), None);
    for point in &mut points {
        point.resets_at = Some(at(point.at.as_second() + 86400));
    }
    assert_eq!(outside::deduction(&points, &calls, 8.0), Some((0.0, false)));
}

use super::{Card, Failure, Window, count, number, percent, rows, text, time};
use crate::clock::Timestamp;
use serde_json::Value;
use std::time::Duration;

pub(super) fn read(v: &Value) -> Result<Card, Failure> {
    let plan = &v["plan"];
    let quota = &v["quota"];
    if !quota.is_object() {
        return Err(Failure::Unavailable);
    }
    let mut windows: Vec<_> = rows(&quota["windows"]).filter_map(window).collect();
    windows.extend(buckets(&quota["credit_buckets"]));
    if windows.is_empty()
        && (plan["family"] == "none" || quota["reason"] == "no_active_subscription")
    {
        return Ok(Card::default());
    }
    if quota["allowed"] == false {
        if windows.is_empty() {
            return Err(Failure::Unavailable);
        }
        for window in &mut windows {
            window.used = 100.;
        }
    }
    Ok(Card {
        plan: text(&plan["name"]).to_owned(),
        until: time(&plan["subscription"]["expires_at_ms"]),
        windows,
        ..Card::default()
    })
}

pub(super) fn partial(v: &Value) -> bool {
    rows(&v["quota"]["windows"]).any(|row| window(row).is_none())
}

fn window(v: &Value) -> Option<Window> {
    let usage = number(&v["used_percent"]).or_else(|| {
        let total = number(&v["total"]).filter(|n| *n > 0.)?;
        Some((total - number(&v["remaining"])?) / total * 100.)
    })?;
    let name = v["name"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(text(&v["type"]));
    let key = name.to_ascii_lowercase().replace(['-', ' '], "_");
    let reset = time(&v["resets_at_ms"]);
    if key.contains("five_hour") || key.contains("5_hour") || key == "5h" {
        return Some(percent("5 hours", usage, 5, reset));
    }
    if key.contains("week") || key == "7d" {
        return Some(percent("7 days", usage, 168, reset));
    }
    let span = [
        ("window_ms", 1),
        ("duration_ms", 1),
        ("window_seconds", 1000),
        ("duration_seconds", 1000),
    ]
    .into_iter()
    .find_map(|(key, scale)| {
        number(&v[key])
            .filter(|n| *n > 0.)
            .map(|n| Duration::from_millis((n as u64).saturating_mul(scale)))
    })
    .unwrap_or_default();
    Some(Window {
        span,
        ..percent(
            if name.is_empty() { "Window" } else { name },
            usage,
            0,
            reset,
        )
    })
}

fn buckets(v: &Value) -> Option<Window> {
    let mut total = 0.;
    let mut left = 0.;
    let mut reset = None;
    let mut expires: Option<(Timestamp, f64)> = None;
    let mut known = false;
    for bucket in rows(v) {
        let Some((cap, remain)) = number(&bucket["total"])
            .filter(|n| *n >= 0.)
            .zip(number(&bucket["remaining"]))
            .or_else(|| number(&bucket["used_percent"]).map(|n| (100., 100. - n)))
        else {
            continue;
        };
        let remain = remain.clamp(0., cap);
        total += cap;
        left += remain;
        known = true;
        if let Some(at) = time(&bucket["resets_at_ms"])
            .filter(|_| reset.is_none() || bucket["type"] == "subscription")
        {
            reset = Some(at);
        }
        if let Some(at) = time(&bucket["expires_at_ms"]).filter(|_| remain > 0.) {
            match &mut expires {
                Some((end, amount)) if at == *end => *amount += remain,
                Some((end, _)) if at > *end => (),
                _ => expires = Some((at, remain)),
            }
        }
    }
    if !known {
        return None;
    }
    let mut w = if total > 0. {
        count("Credits", total - left, total)
    } else {
        percent("Credits", 100., 0, None)
    };
    w.unit = "credits".into();
    w.resets_at = reset;
    if let Some((at, amount)) = expires.filter(|(at, _)| reset.is_none_or(|end| *at < end)) {
        w.runs_out_at = Some(at);
        w.runs_out = amount;
    }
    Some(w)
}

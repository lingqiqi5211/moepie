use super::{Card, Failure, Window, number, percent, rows, span_name, text, time};
use serde_json::Value;
use std::time::Duration;

fn reset(v: &Value) -> Option<crate::clock::Timestamp> {
    ["resetTime", "resetAt", "reset_at", "reset_time"]
        .into_iter()
        .find_map(|key| time(&v[key]))
}

fn counted(v: &Value, name: &str, span: Duration) -> Option<Window> {
    let limit = number(&v["limit"]).filter(|n| *n > 0.)?;
    let used = number(&v["used"]).or_else(|| Some(limit - number(&v["remaining"])?))?;
    Some(Window {
        span,
        ..percent(name, used / limit * 100., 0, reset(v))
    })
}

fn span(v: &Value) -> Duration {
    let duration = number(&v["duration"]).unwrap_or_default().max(0.) as u64;
    let unit = text(&v["timeUnit"]);
    let scale = [
        ("MINUTE", 60),
        ("HOUR", 3600),
        ("DAY", 86400),
        ("WEEK", 604800),
        ("MONTH", 2592000),
    ]
    .into_iter()
    .find_map(|(key, seconds)| unit.contains(key).then_some(seconds))
    .unwrap_or(0);
    Duration::from_secs(duration.saturating_mul(scale))
}

pub(super) fn read(v: &Value) -> Result<Card, Failure> {
    let mut windows: Vec<_> = rows(&v["limits"])
        .filter_map(|limit| {
            let win = &limit["window"];
            let span = span(win);
            let detail = &limit["detail"];
            counted(
                if detail.is_object() { detail } else { win },
                &span_name(span),
                span,
            )
        })
        .collect();
    windows.extend(counted(&v["usage"], "7 days", Duration::from_secs(604800)));
    let mut shares = Vec::<Window>::new();
    for (snake, camel, name, hours) in [
        ("limit_5h", "limit5h", "5 hours", 5),
        ("limit_7d", "limit7d", "7 days", 168),
        ("limit_month_total", "limitMonthTotal", "Month", 720),
        ("limit_month_code", "limitMonthCode", "Month", 720),
    ] {
        let buckets = &v["usages"];
        let bucket = if buckets[snake].is_object() {
            &buckets[snake]
        } else {
            &buckets[camel]
        };
        if let Some(ratio) = number(&bucket["used_ratio"]).or_else(|| number(&bucket["usedRatio"]))
        {
            let window = percent(name, ratio * 100., hours, reset(bucket));
            if !shares.iter().any(|w| w.span == window.span) {
                shares.push(window);
            }
        }
    }
    if !shares.is_empty() {
        windows.retain(|w| !shares.iter().any(|share| share.span == w.span));
        windows.extend(shares);
        windows.sort_by_key(|w| {
            if w.span.is_zero() {
                Duration::MAX
            } else {
                w.span
            }
        });
    }
    if windows.is_empty() {
        return Err(Failure::Unavailable);
    }
    if let Some(extra) = booster(v) {
        if extra.balance.is_some_and(|n| n > 0.) {
            for window in &mut windows {
                window.credits = true;
            }
        }
        windows.push(extra);
    }
    Ok(Card {
        windows,
        ..Card::default()
    })
}

fn booster(v: &Value) -> Option<Window> {
    let wallet = if v["booster_wallet"].is_object() {
        &v["booster_wallet"]
    } else {
        &v["boosterWallet"]
    };
    let balance = &wallet["balance"];
    if balance["type"] != "BOOSTER" || number(&balance["amount"]).is_none_or(|n| n <= 0.) {
        return None;
    }
    let left = (number(&balance["amountLeft"]).unwrap_or(0.).max(0.) / 1e6).round() / 100.;
    let unit = ["monthlyChargeLimit", "monthlyUsed"]
        .into_iter()
        .map(|key| text(&wallet[key]["currency"]))
        .find(|s| !s.is_empty())
        .unwrap_or("USD");
    let unit = if unit.len() == 3 && unit.bytes().all(|b| b.is_ascii_uppercase()) {
        unit
    } else {
        "USD"
    };
    Some(Window {
        name: "Extra usage".into(),
        balance: Some(left),
        unit: unit.into(),
        aside: true,
        ..Window::default()
    })
}

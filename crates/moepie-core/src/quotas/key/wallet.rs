mod expression;

use super::{
    Card, Failure, Window, cmd_total, count, currency, money, number, rows, source::QuotaFormat,
    text, time,
};
use crate::quotas::BalancePart;
use serde_json::Value;
use std::time::Duration;

pub(super) fn read(format: QuotaFormat, sign: &str, v: &Value) -> Result<Option<Card>, Failure> {
    let mut card = Card {
        kind: "balance".into(),
        ..Card::default()
    };
    if matches!(format, QuotaFormat::Deepseek | QuotaFormat::Xiaomi) {
        currency_rows(format, v, &mut card)?;
        return Ok(Some(card));
    }
    let data = &v["data"];
    let amount = match format {
        QuotaFormat::Moonshot => number(&data["available_balance"]),
        QuotaFormat::Openrouter => {
            number(&data["total_credits"]).map(|n| n - number(&data["total_usage"]).unwrap_or(0.))
        }
        QuotaFormat::Siliconflow => number(&data["totalBalance"]),
        QuotaFormat::Stepfun => number(&v["balance"]),
        QuotaFormat::Commandcode => cmd_total(&v["credits"]).map(|(_, total)| total),
        QuotaFormat::Ollama => {
            if !v["purchased"].is_object() && !v["included"].is_object() {
                return Err(Failure::Unavailable);
            }
            let Some(n) = number(&v["purchased"]["balance_usd"]) else {
                return Ok(None);
            };
            Some(n)
        }
        QuotaFormat::Aihubmix => {
            if v["success"] == true {
                number(&data["quota"]).map(|n| n / 500000.)
            } else {
                number(&v["total_usage"]).filter(|n| *n >= 0.)
            }
        }
        _ => None,
    }
    .ok_or(Failure::Unavailable)?;
    card.balance = money(if sign.is_empty() { "$" } else { sign }, amount);
    Ok(Some(card))
}

fn currency_rows(format: QuotaFormat, v: &Value, card: &mut Card) -> Result<(), Failure> {
    let field = if format == QuotaFormat::Deepseek {
        "total_balance"
    } else {
        "total_available"
    };
    let mut amounts: Vec<_> = rows(&v["balance_infos"])
        .filter_map(|row| {
            let n = number(&row[field])?;
            let code = text(&row["currency"]);
            let code = if code.len() == 3 && code.bytes().all(|b| b.is_ascii_alphabetic()) {
                code.to_ascii_uppercase()
            } else {
                String::new()
            };
            Some((code, n, row))
        })
        .collect();
    if amounts.is_empty() {
        return Err(Failure::Unavailable);
    }
    if format == QuotaFormat::Deepseek {
        amounts.sort_by(|a, b| (b.1 > 0.).cmp(&(a.1 > 0.)).then(a.0.cmp(&b.0)));
    }
    card.balance = amounts
        .iter()
        .map(|(code, n, _)| money(currency(code), *n))
        .collect::<Vec<_>>()
        .join(" · ");
    if format == QuotaFormat::Deepseek {
        for (code, _, row) in amounts {
            if let Some((granted, topped)) = number(&row["granted_balance"])
                .filter(|n| *n != 0.)
                .zip(number(&row["topped_up_balance"]))
            {
                for (label, value) in [("Granted", granted), ("Topped up", topped)] {
                    card.balance_split.push(BalancePart {
                        label: label.into(),
                        text: money(currency(&code), value),
                        ..Default::default()
                    });
                }
            }
        }
    }
    Ok(())
}

pub(super) fn custom(field: &str, sub2api: bool, body: &Value) -> Result<Option<Card>, Failure> {
    let windows = if sub2api {
        sub2api_windows(body)
    } else {
        Vec::new()
    };
    let parts = match expression::parts(field, body) {
        Ok(parts) => parts,
        Err(_) if !windows.is_empty() && field == "$remaining" => Vec::new(),
        Err(reason) => return Err(reason),
    };
    let balance = parts
        .iter()
        .map(|part| {
            if part.label.is_empty() {
                part.text.clone()
            } else {
                format!("{} {}", part.label, part.text)
            }
        })
        .collect::<Vec<_>>()
        .join(" · ");
    let show_parts = parts.len() > 1 || parts.iter().any(|part| part.percent.is_some());
    Ok(Some(Card {
        windows,
        balance,
        kind: "balance".into(),
        balance_parts: if show_parts { parts } else { Vec::new() },
        ..Card::default()
    }))
}

fn sub2api_windows(v: &Value) -> Vec<Window> {
    [
        ("5h", "5 hours", 5),
        ("1d", "1 day", 24),
        ("7d", "7 days", 168),
    ]
    .into_iter()
    .filter_map(|(key, name, hours)| {
        rows(&v["rate_limits"])
            .filter(|row| text(&row["window"]) == key)
            .find_map(|row| {
                let limit = number(&row["limit"]).filter(|n| *n > 0.)?;
                Some(Window {
                    unit: "USD".into(),
                    span: Duration::from_secs(hours * 3600),
                    resets_at: time(&row["reset_at"]),
                    ..count(name, number(&row["used"]).unwrap_or(0.), limit)
                })
            })
    })
    .collect()
}

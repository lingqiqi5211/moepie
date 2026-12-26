use super::{
    Context, duration,
    fields::{get, put},
    invalid,
    providers::error,
    safe,
};
use crate::failure;
use moepie_core::{
    budget::{Account, Limit, Limits, Period, Scope},
    catalog::{Discovery, Refresh, RefreshInput, Schedule, refresh_interval},
    clock::TimeZone,
    gateway_settings::Inputs,
    outage::next_reset,
    providers::ProviderSettings as Provider,
    usage::{SqliteLedger, UsageView},
};
use serde_json::{Value, json};
use std::io;

fn bounded(s: &str, max: u32) -> io::Result<u32> {
    s.parse()
        .ok()
        .filter(|n: &u32| *n <= max)
        .ok_or_else(invalid)
}
fn num(s: &str, max: u32) -> io::Result<u32> {
    match s.trim().to_ascii_lowercase().as_str() {
        "off" | "none" | "no" | "-" => Ok(0),
        s => bounded(s, max),
    }
}
fn rest(s: &str) -> io::Result<i32> {
    let s = s.trim().to_ascii_lowercase();
    let n = match s.as_str() {
        "default" | "off" | "none" | "-" => 0,
        v if v.ends_with('d') => bounded(&v[..v.len() - 1], 8)? * 1440,
        v if v.parse::<u32>().is_ok() => num(v, 11520)?,
        v => {
            let mins = duration(v)?.as_secs() / 60;
            if !(1..=11520).contains(&mins) {
                return Err(invalid());
            }
            mins as u32
        }
    };
    Ok(n as i32)
}
fn timing(ctx: &Context<'_>, p: &mut Provider, cmd: &str, values: &[&str]) -> io::Result<String> {
    let field = match cmd {
        "queue" => "queueLimit",
        "rpm" => "maxRPM",
        "at-once" | "accounts-at-once" => "maxAccounts",
        "rest-cap" => "restCap",
        "quota-rest" => "quotaRest",
        _ => return Err(invalid()),
    };
    let m = &mut p.routing;
    let words = match (cmd, values) {
        ("quota-rest", ["until" | "at", t]) => std::slice::from_ref(t),
        _ => values,
    };
    match (field, words) {
        (_, []) => (),
        ("queueLimit", [s] | [s, _]) => {
            put(m, field, json!(num(s, 10000)?))?;
            if let Some(wait) = words.get(1) {
                put(m, "queueWait", json!(num(wait, 3600)?))?;
            }
        }
        ("maxAccounts", [s])
            if matches!(s.trim().to_ascii_lowercase().as_str(), "plugin" | "default") =>
        {
            m.remove(field);
        }
        ("maxAccounts", [s]) => put(m, field, json!(num(s, 1000)?))?,
        ("maxRPM", [s]) => put(m, field, json!(num(s, 10000)?))?,
        ("restCap", [s])
            if matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "off" | "never" | "no"
            ) =>
        {
            put(m, field, json!(-1))?
        }
        ("restCap", [s]) => put(m, field, json!(rest(s)?))?,
        ("quotaRest", [s]) if s.contains(':') => {
            next_reset(s, ctx.now, &TimeZone::system()).ok_or_else(invalid)?;
            m.remove(field);
            put(m, "quotaResetAt", json!(s))?;
        }
        ("quotaRest", [s]) => {
            m.remove("quotaResetAt");
            put(m, field, json!(rest(s)?))?;
        }
        _ => return Err(invalid()),
    }
    let mut text = get(m, field).map_or_else(|| "default".into(), |v| v.to_string());
    if cmd == "queue" {
        text.push_str(&format!(
            ", wait {}s",
            get(m, "queueWait").unwrap_or(json!(0))
        ));
    }
    if matches!(field, "restCap" | "quotaRest") {
        let minutes = get(m, field).and_then(|v| v.as_i64()).unwrap_or_default();
        text = match minutes {
            -1 => "off".into(),
            0 => "default".into(),
            n => {
                let (count, unit) = if n % 1440 == 0 {
                    (n / 1440, "day")
                } else if n % 60 == 0 {
                    (n / 60, "hour")
                } else {
                    (n, "minute")
                };
                format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
            }
        };
    }
    if cmd == "quota-rest"
        && let Some(Value::String(time)) = get(m, "quotaResetAt")
    {
        text = format!("until {time}");
    }
    Ok(text)
}
fn spend(period: &str, amount: &str) -> io::Result<(&'static str, Option<f64>)> {
    let period = match period.to_ascii_lowercase().as_str() {
        "day" | "daily" | "a-day" | "per-day" => "day",
        "week" | "weekly" | "a-week" | "per-week" => "week",
        "month" | "monthly" | "a-month" | "per-month" => "month",
        _ => return Err(invalid()),
    };
    let s = amount.trim().to_ascii_lowercase();
    if matches!(s.as_str(), "off" | "none" | "no" | "-") {
        return Ok((period, None));
    }
    if s.starts_with(['¥', '￥'])
        || ["cny", "rmb", "元", "yuan"]
            .iter()
            .any(|a| s.ends_with(a) || s.starts_with(a))
    {
        return Err(failure(
            1,
            "No exchange rate has been learned yet. Set the budget in USD.",
        ));
    }
    let n = s
        .trim_start_matches('$')
        .trim_end_matches("usd")
        .trim()
        .replace(',', "")
        .parse::<f64>()
        .map_err(|_| invalid())?;
    let usd = Limit::provider_amount(n).map_err(|_| {
        failure(
            1,
            "Budget must round to at least USD 0.0001 and may not exceed USD 1000000",
        )
    })?;
    Ok((period, Some(usd)))
}
fn budget(ctx: &Context<'_>, p: &mut Provider, args: &[&str]) -> io::Result<String> {
    if p.account_only {
        return Err(invalid());
    }
    let mut rows: Vec<Value> =
        serde_json::from_value(get(&p.billing, "budgets").unwrap_or_else(|| json!([])))
            .map_err(|_| invalid())?;
    if let [period, amount] = args {
        let (period, amount) = spend(period, amount)?;
        rows.retain(|r| r["period"] != period);
        if let Some(usd) = amount {
            rows.push(json!({"period":period,"usd":usd}));
        }
        rows.sort_by_key(|r| match r["period"].as_str() {
            Some("day") => 0,
            Some("week") => 1,
            _ => 2,
        });
        put(&mut p.billing, "budgets", json!(rows))?;
    } else if !args.is_empty() {
        return Err(invalid());
    }
    let limits = Limits::new(
        rows.iter()
            .map(|r| {
                Ok(Limit {
                    period: serde_json::from_value(r["period"].clone()).map_err(|_| invalid())?,
                    cost: r["usd"].as_f64().ok_or_else(invalid)?,
                    ..Default::default()
                })
            })
            .collect::<io::Result<Vec<_>>>()?,
    )
    .map_err(|_| invalid())?;
    if limits.as_slice().is_empty() {
        return Ok("no budget".into());
    }
    let db = SqliteLedger::reporting(
        &ctx.root.join("v2"),
        UsageView {
            prices: ctx.frame()?.generation.prices.clone(),
            ..Default::default()
        },
    );
    let statuses = db
        .budget_status(
            Account {
                scope: Scope::Provider,
                id: &p.id,
                limits: &limits,
            },
            ctx.now,
            &TimeZone::system(),
        )
        .ok();
    let mut out = vec![];
    for limit in limits.as_slice() {
        let (period, when) = match limit.period {
            Period::Day => ("day", "today"),
            Period::Week => ("week", "this week"),
            Period::Month => ("month", "this month"),
            _ => return Err(invalid()),
        };
        let usd = limit.cost;
        out.push(
            if let Some(s) = statuses
                .as_ref()
                .and_then(|v| v.iter().find(|s| s.limit.period == limit.period))
            {
                format!(
                    "${:.2} of ${usd:.2} {when} · ${:.2} left (an estimate)",
                    s.cost,
                    s.cost_left()
                )
            } else {
                format!("${usd:.2} per {period} · usage unavailable")
            },
        );
    }
    Ok(out.join("\n"))
}
fn include(ctx: &Context<'_>, p: &mut Provider, args: &[String]) -> io::Result<String> {
    let mut added = Vec::new();
    if !args.is_empty() {
        let rules = if args == ["none"] || args == ["off"] {
            vec![]
        } else {
            Discovery::clean_rules(args).map_err(error)?
        };
        put(&mut p.discovery, "autoInclude", json!(rules))?;
        if !rules.is_empty() {
            let mut input = Inputs::read(ctx.root, ctx.now).map_err(|_| invalid())?;
            if let Some(live) = input.listings.remove(&p.id) {
                let (next, matches) = Refresh {
                    live,
                    ..Default::default()
                }
                .preview_with_additions(RefreshInput {
                    source: p,
                    old: None,
                    prefs: &input.settings.preferences,
                    db: &input.sources.metadata,
                })
                .map_err(error)?;
                added = matches;
                *p = next;
            }
        }
    }
    let rules = Discovery::read(p).map_err(|_| invalid())?.auto_include;
    let mut text = if rules.is_empty() {
        "no auto-include rules".into()
    } else {
        rules.join(", ")
    };
    if !added.is_empty() {
        text.push_str(&format!(
            "\n+ exposed now, as its rules match them: {}",
            added.join(", ")
        ));
    }
    Ok(text)
}

pub(super) fn run(
    ctx: &Context<'_>,
    p: &mut Provider,
    cmd: &str,
    args: &[String],
) -> io::Result<String> {
    let words = args.iter().map(String::as_str).collect::<Vec<_>>();
    let value = match (cmd, words.as_slice()) {
        ("budget" | "budgets", args) => {
            return Ok(format!("{} · {}\n", safe(&p.name), budget(ctx, p, args)?));
        }
        ("first-token", [] | [_]) => {
            if let Some(s) = words.first() {
                let token = s.trim().to_ascii_lowercase();
                p.options.first_token_seconds = match token.strip_suffix('s') {
                    Some(digits) => bounded(digits, 600)?,
                    None => num(&token, 600)?,
                };
            }
            format!("{}s", p.options.first_token_seconds)
        }
        ("auto-include" | "refresh-every", [_, ..]) if Schedule::initial_only(p) => {
            return Err(invalid());
        }
        ("refresh-every", [] | [_]) => {
            if let Some(v) = words.first() {
                let mut schedule = v.trim().to_lowercase();
                if refresh_interval(v).map_err(|_| invalid())?.is_none() {
                    let mut defaults = p.clone();
                    defaults.discovery.remove("refreshEvery");
                    schedule = if Schedule::configured_interval(&defaults, ctx.now).is_some() {
                        "off".into()
                    } else {
                        String::new()
                    };
                }
                put(&mut p.discovery, "refreshEvery", json!(schedule))?;
            }
            let every = Discovery::read(p).map_err(|_| invalid())?.refresh_every;
            match Schedule::configured_interval(p, ctx.now) {
                None => "only when asked".into(),
                Some(_) if !every.is_empty() => every,
                Some(period) => {
                    let mins = period.as_secs() / 60;
                    if mins.is_multiple_of(60) {
                        format!("{}h", mins / 60)
                    } else {
                        format!("{mins}m")
                    }
                }
            }
        }
        ("auto-include", _) => include(ctx, p, args)?,
        _ => timing(ctx, p, cmd, &words)?,
    };
    Ok(format!("{} {cmd} {value}\n", safe(&p.name)))
}

mod kimi;
mod minimax;
mod stepfun;

use super::{
    Card, Failure, Window, cmd_total, count, money, number, percent, rows, source::QuotaFormat,
    text, time,
};
use crate::clock::Timestamp;
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

pub(super) fn read(format: QuotaFormat, body: &Value) -> Result<Option<Card>, Failure> {
    let mut card = match format {
        QuotaFormat::Zhipu => zhipu(body)?,
        QuotaFormat::Kimi => kimi::read(body)?,
        QuotaFormat::Opencode => opencode(body)?,
        QuotaFormat::Commandcode => commandcode(body),
        QuotaFormat::Minimax => minimax::read(body)?,
        QuotaFormat::Ollama => ollama(body)?,
        QuotaFormat::Xiaomi => xiaomi(body)?,
        QuotaFormat::Stepfun => stepfun::read(body)?,
        _ => return Err(Failure::Unavailable),
    };
    card.kind = "plan".into();
    Ok((!card.windows.is_empty()).then_some(card))
}

pub(super) fn stepfun_partial(body: &Value) -> bool {
    stepfun::partial(body)
}

fn zhipu(body: &Value) -> Result<Card, Failure> {
    let code = number(&body["code"]).or_else(|| number(&body["error"]["code"]));
    match code.map(|n| n as i64) {
        Some(1000..=1005) => return Err(Failure::Unauthorized),
        Some(1301..=1305 | 1310 | 1311) => return Err(Failure::Temporary),
        _ => {}
    }
    let data = &body["data"];
    if body["success"] == false || !data.is_object() {
        return Err(Failure::Unavailable);
    }
    let windows = rows(&data["limits"])
        .map(|v| {
            let used = number(&v["percentage"]).unwrap_or_default();
            let reset = time(&v["nextResetTime"]);
            let hours = number(&v["number"])
                .filter(|n| *n > 0.)
                .map_or(5, |n| n as u64);
            if text(&v["type"]).eq_ignore_ascii_case("TIME_LIMIT") {
                return Window {
                    aside: true,
                    ..percent("MCP · Month", used, 0, reset)
                };
            }
            match v["unit"].as_u64() {
                Some(3) => percent(&format!("{hours} hours"), used, hours, reset),
                Some(6) => percent("7 days", used, 168, reset),
                _ => percent("Allowance", used, 0, reset),
            }
        })
        .collect();
    Ok(Card {
        windows,
        plan: text(&data["level"]).into(),
        ..Card::default()
    })
}

fn opencode(v: &Value) -> Result<Card, Failure> {
    let windows: Vec<_> = [
        ("rolling", "5 hours", 5),
        ("weekly", "7 days", 168),
        ("monthly", "Month", 0),
    ]
    .into_iter()
    .filter_map(|(key, name, hours)| {
        let v = &v["usage"][key];
        let used = number(&v["percent"])?;
        let resets_at = if used > 0. {
            time(&v["resetsAt"])
        } else {
            None
        };
        Some(percent(name, used, hours, resets_at))
    })
    .collect();
    if windows.is_empty() {
        return Err(Failure::Unavailable);
    }
    Ok(Card {
        windows,
        ..Card::default()
    })
}

fn xiaomi(v: &Value) -> Result<Card, Failure> {
    let quota = &v["quota"];
    let total = number(&quota["total_credits"])
        .filter(|n| *n > 0.)
        .ok_or(Failure::Unavailable)?;
    let used = number(&quota["used_credits"]).ok_or(Failure::Unavailable)?;
    let window = Window {
        unit: "credits".into(),
        ..term(
            count("Credits", used, total),
            &v["period"],
            "start_at",
            "end_at",
        )
    };
    Ok(Card {
        windows: vec![window],
        plan: text(&v["plan_code"]).into(),
        ..Card::default()
    })
}

pub(super) fn term(mut w: Window, range: &Value, start: &str, end: &str) -> Window {
    let get = |key: &str| {
        time(&range[key]).or_else(|| {
            let t = text(&range[key]);
            let (day, clock) = t.split_once(' ')?;
            format!("{day}T{clock}Z").parse().ok()
        })
    };
    w.resets_at = get(end);
    if let Some((start, end)) = get(start)
        .zip(w.resets_at)
        .filter(|(start, end)| end > start)
    {
        w.span = Duration::from_secs((end.as_second() - start.as_second()) as u64);
    }
    w
}

fn ollama(v: &Value) -> Result<Card, Failure> {
    if !v["included"].is_object() && !v["purchased"].is_object() {
        return Err(Failure::Unavailable);
    }
    let included = &v["included"];
    let has_credits = number(&v["purchased"]["balance_usd"]).is_some_and(|n| n > 0.);
    let mut windows: Vec<_> = [("session", "Session limit", 0), ("weekly", "Weekly", 168)]
        .into_iter()
        .filter_map(|(key, name, hours)| {
            let v = &included[key];
            let left = number(&v["remaining_percent"])?;
            Some(percent(name, 100. - left, hours, time(&v["resets_at"])))
        })
        .collect();
    if let Some((limit, left)) = number(&included["allowance_usd"])
        .filter(|n| *n > 0.)
        .zip(number(&included["balance_usd"]))
    {
        let mut window = term(
            count("Allowance", (limit - left).clamp(0., limit), limit),
            &included["period"],
            "from",
            "until",
        );
        if (27..=32).contains(&(window.span.as_secs() / 86400)) {
            window.name = "Month".into();
        }
        window.unit = "USD".into();
        windows.push(window);
    }
    for w in &mut windows {
        w.aside = has_credits;
    }
    Ok(Card {
        windows,
        ..Card::default()
    })
}

fn commandcode(v: &Value) -> Card {
    let windows: Vec<_> = [("fiveHour", "5 hours", 5), ("weekly", "Weekly", 168)]
        .into_iter()
        .filter_map(|(key, name, hours)| {
            let v = &v["windowLimits"][key];
            let (used, cap) = number(&v["used"]).zip(number(&v["cap"]).filter(|n| *n > 0.))?;
            Some(percent(name, used / cap * 100., hours, time(&v["resetAt"])))
        })
        .collect();
    // Without usage windows this key only spends its purchased balance.
    if windows.is_empty() {
        return Card::default();
    }
    let mut card = Card {
        windows,
        ..Card::default()
    };
    let credits = &v["credits"];
    CommandPlan::of(text(&credits["planId"]), time(&credits["resetsAt"])).fill(&mut card, credits);
    card
}

/// Keep only recognized plan data, never a subscription response or a raw key.
#[derive(Clone, Copy, Default)]
pub struct CommandPlan {
    name: &'static str,
    monthly: f64,
    until: Option<Timestamp>,
}

impl CommandPlan {
    fn of(id: &str, until: Option<Timestamp>) -> Self {
        const PLANS: [(&str, &str, f64); 8] = [
            ("individual-provider", "Provider", 15.),
            ("individual-pro-v1", "Pro", 80.),
            ("individual-goat", "GOAT", 70.),
            ("individual-ultra", "Ultra", 300.),
            ("individual-max", "Max", 150.),
            ("individual-pro", "Pro", 30.),
            ("individual-go", "Go", 10.),
            ("teams-pro", "Teams Pro", 40.),
        ];
        let id = id.to_ascii_lowercase().replace('_', "-");
        PLANS
            .into_iter()
            .find(|(key, _, _)| id.starts_with(key))
            .map(|(_, name, monthly)| Self {
                name,
                monthly,
                until,
            })
            .unwrap_or_default()
    }

    /// An unreadable subscription (even HTTP 200 with success=false) must
    /// preserve the previous plan. A canceled subscription clears it.
    pub fn read(body: &Value) -> Option<Self> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Billing<'a> {
            plan_id: Option<&'a str>,
            status: Option<&'a str>,
        }
        if !body.is_object() || !(body["success"].is_null() || body["success"] == true) {
            return None;
        }
        let data = &body["data"];
        if data.is_null() {
            return Some(Self::default());
        }
        let plan = Billing::deserialize(data).ok()?;
        if matches!(plan.status, Some("canceled" | "incomplete_expired")) {
            return Some(Self::default());
        }
        Some(Self::of(
            plan.plan_id.unwrap_or_default(),
            time(&data["currentPeriodEnd"]),
        ))
    }

    pub fn supplement(mut self, card: &mut Card, credits: &Value, now: Timestamp) {
        self.until = self.until.filter(|until| *until > now);
        self.fill(card, credits);
    }

    fn fill(self, card: &mut Card, credits: &Value) {
        if self.name.is_empty() {
            return;
        }
        card.plan = self.name.into();
        if let Some((monthly, left)) = cmd_total(credits) {
            let pool = self.monthly.max(monthly) + (left - monthly);
            let used = (pool - left).max(0.);
            card.windows.push(Window {
                display: format!("{} / {}", money("$", used), money("$", pool)),
                ..percent("Credits", used / pool * 100., 0, self.until)
            });
        }
    }
}

fn span_name(span: Duration) -> String {
    let minutes = span.as_secs() / 60;
    match minutes {
        0 => "Allowance".into(),
        43200 => "Month".into(),
        n if n > 1440 && n % 1440 == 0 => format!("{} days", n / 1440),
        n if n % 60 == 0 => format!("{} hours", n / 60),
        n => format!("{n} minutes"),
    }
}

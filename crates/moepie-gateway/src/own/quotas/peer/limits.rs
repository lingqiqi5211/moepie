use super::{Job, PeerCard, PeerError};
use moepie_core::{
    clock::Timestamp,
    quotas::{Card, Window, key},
};
use serde_json::{Value, json};

pub(super) fn name(job: &Job<'_>, card: &mut Card) {
    card.provider = format!("{}/~keys", job.p.id);
    card.kind = "plan".into();
    card.user = key::key_owner(job.p, job.k, job.now).user;
    key::scrub_card(job.p, card);
}

pub(super) fn card(job: &Job<'_>, value: &Value, now: Timestamp) -> Result<PeerCard, PeerError> {
    let limited = value["limited"].as_bool().ok_or(PeerError::Unavailable)?;
    let mut card = job.base("");
    name(job, &mut card);
    card.read_at = Some(now);
    let main = &value["limit"];
    let mut limit = json!({"limited": false});
    if limited && main.is_object() {
        let all = value["limits"]
            .as_array()
            .filter(|r| !r.is_empty())
            .map_or_else(|| std::slice::from_ref(main), Vec::as_slice);
        card.windows = all.iter().flat_map(windows).collect();
        if !card.windows.is_empty() {
            limit["limited"] = json!(true);
            for name in ["days", "hours", "calls", "unpriced"] {
                if let Some(n) = main[name].as_u64() {
                    limit[name] = json!(n);
                }
            }
            if let Some(period @ ("day" | "week" | "month" | "days" | "hours")) =
                main["period"].as_str()
            {
                limit["period"] = json!(period);
            }
            for name in ["start", "reset"] {
                if let Some(at) = at(&main[name]) {
                    limit[name] = json!(at.to_string());
                }
            }
            if let Some(spent) = main["spent"].as_bool() {
                limit["spent"] = json!(spent);
            }
            if main["tokenLimit"].as_i64().is_some_and(|n| n > 0)
                && let Some(n) = main["tokensLeft"].as_i64()
            {
                limit["tokensLeft"] = json!(n);
            }
            if number(&main["costLimit"]).is_some_and(|n| n > 0.)
                && let Some(n) = number(&main["costLeft"])
            {
                limit["costLeft"] = json!(n);
            }
        }
    }
    if card.windows.is_empty() {
        card.windows.push(Window {
            name: "Limit".into(),
            unlimited: true,
            ..Window::default()
        });
    }
    let id = job.k.legacy_fingerprint();
    limit["pin"] = json!(crate::own::accounts::pin(&job.p.id, &id));
    Ok(PeerCard {
        card,
        limit: Some(limit),
    })
}

fn at(v: &Value) -> Option<Timestamp> {
    v.as_str()?.parse().ok()
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.abs() <= 1e100)
}

fn windows(row: &Value) -> impl Iterator<Item = Window> {
    let period = match row["period"].as_str() {
        Some("day") => "today",
        Some("week") => "this week",
        Some("month") => "this month",
        _ => "this cycle",
    };
    [
        ("Tokens", "tokenLimit", "tokens", "tokens"),
        ("Spend", "costLimit", "cost", "USD"),
    ]
    .into_iter()
    .filter_map(move |(name, cap, used, unit)| {
        let limit = number(&row[cap]).filter(|n| *n > 0.)?;
        let amount = number(&row[used]).unwrap_or(0.);
        Some(Window {
            name: format!("{name} {period}"),
            used: ((amount / limit * 1000.).round() / 10.).clamp(0., 100.),
            resets_at: at(&row["reset"]),
            amount: if unit == "USD" {
                (amount * 100.).round() / 100.
            } else {
                amount
            },
            limit,
            unit: unit.into(),
            ..Window::default()
        })
    })
}

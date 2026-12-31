use super::Runtime;
use moepie_core::{
    accounts::AccountKey,
    logins::proxy::Route,
    plugins::{Failure as HostFailure, projection::Projection, rpc},
    providers::ProviderSettings,
    quotas::{Card, Failure, ResetCard, ResetCredits, Window},
};
use std::time::Duration;
use tokio::time::Instant;

pub(super) async fn read(
    runtime: &Runtime,
    directory: &Projection,
    provider: &ProviderSettings,
    key: &AccountKey,
    user: &str,
) -> Result<Option<Card>, Failure> {
    let Some((_, vendor)) = directory.serving(&key.provider) else {
        return Ok(None);
    };
    if !vendor.usage {
        return Ok(None);
    }
    let (host, mut target) = directory.target(key).ok_or(Failure::Plugin)?;
    target.proxy = Route::choose(provider, Some(user), None)
        .map_err(|_| Failure::Unavailable)?
        .choice()
        .unwrap_or_default()
        .into();
    target.global = directory.global_proxy().await;
    let observed = runtime.clock.now();
    let reading = host
        .usage(target, Instant::now() + Duration::from_secs(20))
        .await
        .map_err(|error| match error {
            rpc::Error::Host(HostFailure::Timeout) => Failure::Temporary,
            rpc::Error::Host(HostFailure::Busy) => Failure::Deferred,
            _ => Failure::Plugin,
        })?;
    if reading.sign_in == "expired" {
        return Err(Failure::Unauthorized);
    }
    if reading.failed {
        return Err(Failure::Plugin);
    }
    let ephemeral = reading
        .windows
        .iter()
        .any(|w| !w.models.is_empty() || !w.not_models.is_empty());
    Ok(Some(Card {
        windows: reading.windows.into_iter().filter_map(window).collect(),
        read_at: Some(observed),
        plan: reading.plan,
        until: reading.until.parse().ok(),
        balance: reading.balance,
        renew: reading.renew,
        resets: reading.resets.map(resets),
        ephemeral,
        ..Card::default()
    }))
}

fn resets(raw: rpc::Resets) -> ResetCredits {
    let count = |n: f64| {
        if n.is_finite() && n >= 0.0 && n < i64::MAX as f64 {
            n as i64
        } else {
            0
        }
    };
    let mut each: Vec<_> = raw
        .each
        .into_iter()
        .map(|reset| ResetCard {
            until: reset.until.parse().ok(),
            window: reset.window,
            ..ResetCard::default()
        })
        .collect();
    each.sort_by_key(|c| (c.until.is_none(), c.until));
    ResetCredits {
        count: count(raw.count),
        until: raw.until.parse().ok(),
        by_window: raw.by_window,
        five_hour: count(raw.five_hour),
        weekly: count(raw.weekly),
        team: raw.team,
        each,
    }
}

fn window(w: rpc::Window) -> Option<Window> {
    // The legacy span and reset arithmetic uses a signed nanosecond duration.
    const MAX_SECONDS: f64 = i64::MAX as f64 / 1e9;
    let used = w.used.or_else(|| {
        (w.limit > 0.0 && w.amount > 0.0 && w.balance.is_none()).then(|| w.amount / w.limit * 100.0)
    });
    if [used.unwrap_or_default(), w.amount, w.limit, w.runs_out]
        .into_iter()
        .chain(w.balance)
        .any(|n| !n.is_finite() || n.abs() > 1e100)
        || [w.span, w.reset_secs]
            .into_iter()
            .any(|n| !(0.0..MAX_SECONDS).contains(&n))
    {
        return None;
    }
    let text = w.balance.is_none()
        && (used.is_none() && !w.aside
            || w.aside
                && !w.display.is_empty()
                && used.unwrap_or_default() == 0.0
                && w.amount == 0.0
                && w.limit == 0.0);
    let credits = w.credits && used.is_some() && !text;
    Some(Window {
        name: w.name,
        model: w.model.to_lowercase(),
        models: w.models,
        not_models: w.not_models,
        used: used.unwrap_or_default(),
        balance: w.balance,
        text,
        display: w.display,
        amount: w.amount,
        limit: w.limit,
        unit: w.unit,
        span: Duration::try_from_secs_f64(w.span).ok()?,
        aside: !credits && (w.aside || text),
        resets_at: w.resets_at.parse().ok(),
        reset_secs: w.reset_secs as u64,
        runs_out_at: w.runs_out_at.parse().ok(),
        runs_out: w.runs_out,
        family: w.family,
        pool: w.pool,
        credits,
        ..Window::default()
    })
}

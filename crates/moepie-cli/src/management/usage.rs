//! Usage is read from an existing ledger. CSV goes directly to the caller's
//! writer so large exports never accumulate in the command process.
use super::{Context, duration, invalid, safe};
use crate::failure;
use moepie_core::{
    access::{self, KeyStore},
    clock::{TimeZone, Timestamp},
    gateway_settings::GatewaySettings,
    providers::ProviderSet,
    usage::{Filter, Group, SqliteLedger, Summary, Totals, UsageView},
};
use std::{
    io::{self, Write},
    time::Duration,
};

#[derive(clap::Args)]
#[command(
    after_help = "usage [--csv [--account NAME]] [--days N | --last DURATION] [today | 7d | 30d | all]"
)]
pub struct Arguments {
    #[arg(allow_hyphen_values = true)]
    args: Vec<String>,
}

#[derive(Default)]
struct Options {
    csv: bool,
    account: Option<String>,
    days: Option<String>,
    last: Option<String>,
    period: Option<String>,
}

impl Arguments {
    pub(super) fn write(self, ctx: &Context<'_>, out: impl Write) -> io::Result<()> {
        let mut args = self.args;
        let mut opts = Options::default();
        if let Some(index) = args.iter().position(|s| s == "--csv") {
            args.remove(index);
            opts.csv = true;
        }
        // The original account selector accepts a separate name only, even
        // though the rolling window options also accept inline values.
        if let Some(index) = args.iter().position(|s| s == "--account") {
            if !opts.csv || index + 1 >= args.len() {
                return Err(invalid());
            }
            opts.account = Some(args.remove(index + 1));
            args.remove(index);
        }
        let mut iter = args.into_iter();
        while let Some(word) = iter.next() {
            let (flag, inline) = word
                .split_once('=')
                .map_or((word.as_str(), None), |(f, v)| (f, Some(v.to_owned())));
            let slot = match flag {
                "--days" => &mut opts.days,
                "--last" => &mut opts.last,
                _ if opts.period.is_none() => {
                    opts.period = Some(word);
                    continue;
                }
                _ => return Err(invalid()),
            };
            *slot =
                Some(inline.or_else(|| iter.next()).ok_or_else(invalid)?).filter(|v| !v.is_empty());
        }
        opts.write(ctx, out)
    }
}

impl Options {
    fn window(&self, now: Timestamp) -> io::Result<(Filter, String)> {
        let rolling = match (&self.days, &self.last) {
            (Some(_), Some(_)) => return Err(invalid()),
            (Some(n), _) => {
                let n = n.parse::<f64>().map_err(|_| invalid())?;
                if !(0.0..=36500.).contains(&n) {
                    return Err(invalid());
                }
                Some(Duration::from_nanos((n * 86400.0 * 1e9) as u64))
            }
            (_, Some(v)) => Some(duration(v)?),
            _ => None,
        };
        if let Some(d) = rolling {
            if self.period.is_some() || d.is_zero() || d.as_nanos() > i64::MAX as u128 {
                return Err(invalid());
            }
            let from = now.checked_sub(d).map_err(|_| invalid())?;
            return Ok((
                Filter {
                    from: Some(from),
                    ..Default::default()
                },
                format!("last {}", window_name(d)),
            ));
        }
        let (days, title) = match self
            .period
            .as_deref()
            .unwrap_or("month")
            .to_ascii_lowercase()
            .as_str()
        {
            "day" | "today" => (1, "today"),
            "week" | "7d" => (7, "last 7 days"),
            "month" | "30d" => (30, "last 30 days"),
            "all" => return Ok((Filter::default(), "all time".into())),
            _ => return Err(invalid()),
        };
        let mut f = Filter::calendar(now, days, &TimeZone::system()).map_err(|_| invalid())?;
        // Preset periods start at local midnight and have no upper bound.
        f.to = None;
        Ok((f, title.into()))
    }
    pub(super) fn write(self, ctx: &Context<'_>, mut out: impl Write) -> io::Result<()> {
        let (mut filter, title) = self.window(ctx.now)?;
        filter.provider_account = self.account.filter(|s| !s.is_empty());
        let frame = match ctx.frame() {
            Ok(frame) => Some(frame),
            Err(e) if self.csv => return Err(e),
            // A text report can still show recorded usage without live settings.
            Err(_) => None,
        };
        let view = frame
            .as_ref()
            .map_or_else(UsageView::default, |f| UsageView {
                prices: f.generation.prices.clone(),
                names: UsageView::reporting_names(&f.generation.settings, !self.csv),
            });
        let db = SqliteLedger::reporting(&ctx.root.join("v2"), view);
        let unavailable = |_| failure(1, "Cannot read the usage ledger");
        if self.csv {
            return db.write_csv(&filter, out).map_err(unavailable);
        }
        let mut report = db.summary(&filter).map_err(unavailable)?;
        if !report.keys.is_empty() {
            if let Some(frame) = frame {
                upstream_names(&mut report, &frame.generation.providers);
            } else if let Ok(set) = ctx.providers() {
                upstream_names(&mut report, &set);
            }
        }
        if !report.callers.is_empty()
            && let Ok(list) = KeyStore::new(ctx.root.join("v2").join(access::FILE_NAME)).list()
        {
            for key in list.keys {
                if !key.name.trim().is_empty() {
                    report.caller_names.insert(key.id, key.name);
                }
            }
        }
        let currency = if GatewaySettings::display_cny(ctx.root) {
            Currency::Cny
        } else {
            Currency::Usd
        };
        if matches!(currency, Currency::Cny) {
            writeln!(
                io::stderr().lock(),
                "CNY amounts estimated at a fixed rate of 7.2 per USD."
            )?;
        }
        out.write_all(render(&report, &title, currency).as_bytes())
    }
}

fn upstream_names(report: &mut Summary, set: &ProviderSet) {
    let selected: std::collections::HashSet<_> = report
        .keys
        .iter()
        .filter_map(|g| Some((g.provider.as_deref()?, g.value.as_deref()?)))
        .collect();
    for provider in &set.providers {
        for key in &provider.keys {
            let Some(label) = key.label.as_ref().filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            for id in [key.id.as_str(), &key.legacy_fingerprint()] {
                if selected.contains(&(provider.id.as_str(), id)) {
                    let name = super::providers::redact(provider, label.clone());
                    report
                        .key_names
                        .insert((provider.id.clone(), id.to_owned()), name);
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Currency {
    Usd,
    Cny,
}
fn plural(n: i64, unit: &str) -> String {
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}
fn window_name(d: Duration) -> String {
    let seconds = d.as_secs();
    match (d.subsec_nanos(), seconds % 86400, seconds % 3600) {
        (0, 0, _) => plural((seconds / 86400) as i64, "day"),
        (0, _, 0) => plural((seconds / 3600) as i64, "hour"),
        _ => plural(d.as_nanos().div_ceil(60_000_000_000) as i64, "minute"),
    }
}
fn tokens(n: i64) -> String {
    let value = n as f64;
    match n {
        1_000_000_000.. => format!("{:.2}B", value / 1e9),
        10_000_000.. => format!("{:.0}M", value / 1e6),
        1_000_000.. => format!("{:.1}M", value / 1e6),
        100_000.. => format!("{:.0}K", value / 1e3),
        1_000.. => format!("{:.1}K", value / 1e3),
        _ => n.to_string(),
    }
}
fn count(t: &Totals) -> i64 {
    t.input.saturating_add(t.output)
}
fn cost(t: &Totals, currency: Currency) -> String {
    let usd = t.cost_usd.unwrap_or_default();
    if usd == 0. && t.unpriced > 0 {
        return "no price".into();
    }
    let (amount, sign) = match currency {
        Currency::Cny => (usd * 7.2, "¥"),
        Currency::Usd => (usd, "$"),
    };
    let decimals = if amount >= 100. {
        0
    } else if amount >= 1. {
        2
    } else {
        3
    };
    format!(
        "≈{sign}{amount:.decimals$}{}",
        if t.unpriced > 0 { "+" } else { "" }
    )
}
fn credits(t: &Totals) -> String {
    match t.credits {
        None => String::new(),
        Some(n) if n > 0. && n < 0.01 => " · <0.01 credits".into(),
        Some(n) => format!(" · {} credits", (n * 100.).round() / 100.),
    }
}
fn speed(t: &Totals) -> String {
    if t.timed == 0 {
        return String::new();
    }
    let ms = t.mean_ttft_ms();
    let mut s = if ms < 1000 {
        format!(" · ttft {ms} ms")
    } else {
        format!(" · ttft {:.1} s", ms as f64 / 1000.)
    };
    if t.speed() > 0. {
        s.push_str(&format!(" · {:.0} tok/s", t.speed()));
    }
    s
}
fn headline(t: &Totals, title: &str, currency: Currency) -> String {
    let mut s = format!(
        "{} tokens {title} · {} · {}",
        tokens(count(t)),
        plural(t.requests, "call"),
        cost(t, currency)
    );
    if t.unpriced > 0 {
        s.push_str(&format!(" ({} unpriced)", plural(t.unpriced, "call")));
    }
    s.push_str(&credits(t));
    s.push_str(&format!(
        "\n  in {}  out {}  cache read {}  cache write {}  reasoning {}",
        tokens(t.input),
        tokens(t.output),
        tokens(t.cache_read),
        tokens(t.cache_write),
        tokens(t.reasoning)
    ));
    if t.errors > 0 {
        s.push_str(&format!(" · {}", plural(t.errors, "error")));
    }
    if t.retried > 0 {
        s.push_str(&format!(" · {} answered on a retry", t.retried));
    }
    s.push('\n');
    s
}
fn label(s: &Summary, kind: &str, g: &Group) -> String {
    let id = g.value.as_deref().unwrap_or_default();
    let provider = g.provider.as_deref().unwrap_or_default();
    match kind {
        "models" => {
            let mut name = match &g.router {
                Some(router) => format!("{provider}/{router} → {id}"),
                None => format!("{provider}/{id}"),
            };
            if let Some(place) = &g.place {
                name.push_str(&format!(" @ {place}"));
            }
            name
        }
        "upstream provider keys" => {
            let key = s
                .key_names
                .get(&(provider.into(), id.into()))
                .filter(|v| !v.is_empty())
                .map_or(id, String::as_str);
            format!("{provider} / {key}")
        }
        "accounts" => format!("{provider} / {id}"),
        "gateway keys" => s
            .caller_names
            .get(id)
            .filter(|v| !v.is_empty())
            .cloned()
            .unwrap_or_else(|| id.into()),
        "sessions" => format!("{}  {id}", g.session_agent.as_deref().unwrap_or_default()),
        _ => id.into(),
    }
}
fn render(s: &Summary, title: &str, currency: Currency) -> String {
    if s.totals.requests == 0 {
        return format!(
            "no calls {title} · route an agent through moepie and its usage shows up here\n"
        );
    }
    let mut out = headline(&s.totals, title, currency);
    let total = count(&s.totals);
    for (name, rows) in [
        ("agents", &s.agents),
        ("models", &s.models),
        ("upstream provider keys", &s.keys),
        ("accounts", &s.accounts),
        ("gateway keys", &s.callers),
        ("sessions", &s.sessions),
    ] {
        if rows.is_empty() {
            continue;
        }
        out.push_str(&format!("\n  {name}"));
        if name == "sessions" && rows.len() < s.session_count {
            out.push_str(&format!(" · top {} of {}", rows.len(), s.session_count));
        }
        out.push('\n');
        for g in rows {
            let t = &g.totals;
            let fraction = if total > 0 {
                format!("{:3.0}%", 100. * count(t) as f64 / total as f64)
            } else {
                String::new()
            };
            out.push_str(&format!(
                "  {}\t{fraction}\t{}\t{}\t{}{}{}\n",
                safe(&label(s, name, g)),
                tokens(count(t)),
                plural(t.requests, "call"),
                cost(t, currency),
                speed(t),
                credits(t)
            ));
        }
    }
    out
}

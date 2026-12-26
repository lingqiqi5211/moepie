use super::{Context, invalid, safe, tokens};
use moepie_core::{
    access::{Edit, Key},
    budget::{Account, Limit, Period, Scope, Status},
    clock::{TimeZone, Timestamp},
    usage::{SqliteLedger, UsageView},
};
use std::io;

#[derive(clap::Args)]
pub struct Arguments {
    pub(super) id: String,
    /// list | off | reset [N] | remove N | [add] day/week/month/Nd/Nh
    #[arg(num_args=0..=2)]
    window: Vec<String>,
    #[arg(long)]
    tokens: Option<String>,
    #[arg(long)]
    cost: Option<String>,
    #[arg(long)]
    cache_reads: bool,
}
impl Arguments {
    pub(super) fn edit(&self, have: &[Limit]) -> io::Result<Option<Edit>> {
        let args = self.window.iter().map(String::as_str).collect::<Vec<_>>();
        let nth = |s: &str| {
            s.parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .filter(|&n| n < have.len())
                .ok_or_else(invalid)
        };
        if self.tokens.is_none() && self.cost.is_none() && !self.cache_reads {
            return Ok(match args.as_slice() {
                [] | ["list"] => None,
                ["off"] => Some(Edit::Limit(None, Limit::default())),
                ["remove", n] => Some(Edit::Limit(Some(nth(n)?), Limit::default())),
                ["reset"] => Some(Edit::Reset(None)),
                ["reset", n] => Some(Edit::Reset(Some(nth(n)?))),
                _ => return Err(invalid()),
            });
        }
        let (append, window) = match args.as_slice() {
            [w] => (false, *w),
            ["add", w] => (true, *w),
            _ => return Err(invalid()),
        };
        let mut cap = Limit {
            tokens: self
                .tokens
                .as_deref()
                .map(tokens)
                .transpose()?
                .unwrap_or_default(),
            cost: self
                .cost
                .as_deref()
                .map(|s| {
                    s.strip_prefix('$')
                        .unwrap_or(s)
                        .parse::<f64>()
                        .map_err(|_| invalid())
                })
                .transpose()?
                .unwrap_or_default(),
            cache_reads: self.cache_reads,
            ..Default::default()
        };
        if cap.tokens == 0 && cap.cost == 0. {
            return Err(invalid());
        }
        cap.period = match window {
            "day" => Period::Day,
            "week" => Period::Week,
            "month" => Period::Month,
            w if w.ends_with('h') => {
                cap.hours = w[..w.len() - 1].parse().map_err(|_| invalid())?;
                Period::Hours
            }
            w if w.ends_with('d') => {
                cap.days = w[..w.len() - 1].parse().map_err(|_| invalid())?;
                Period::Days
            }
            _ => return Err(invalid()),
        };
        let slot = if append {
            Some(have.len())
        } else if have.len() > 1 {
            Some(
                have.iter()
                    .position(|v| (v.period, v.days, v.hours) == (cap.period, cap.days, cap.hours))
                    .ok_or_else(invalid)?,
            )
        } else {
            None
        };
        Ok(Some(Edit::Limit(slot, cap)))
    }
}

pub(super) fn ledger(ctx: &Context<'_>, keys: &[Key]) -> io::Result<Option<SqliteLedger>> {
    if keys.iter().all(|k| k.limits.as_slice().is_empty()) {
        return Ok(None);
    }
    let db = SqliteLedger::reporting(
        &ctx.root.join("v2"),
        UsageView {
            prices: ctx.frame()?.generation.prices.clone(),
            ..Default::default()
        },
    );
    Ok(Some(db))
}
fn statuses(ctx: &Context<'_>, k: &Key, db: Option<&SqliteLedger>) -> io::Result<Vec<Status>> {
    let Some(db) = db else { return Ok(vec![]) };
    let account = Account {
        scope: Scope::Key,
        id: &k.id,
        limits: &k.limits,
    };
    db.budget_status(account, ctx.now, &TimeZone::system())
        .map_err(|_| crate::failure(1, "Cannot read usage for gateway key limits"))
}
fn period(l: Limit) -> String {
    match l.period {
        Period::Day => "per day".into(),
        Period::Week => "per week".into(),
        Period::Month => "per month".into(),
        Period::Days => format!("every {} days", l.days),
        Period::Hours => format!("every {} hours", l.hours),
    }
}
fn local(t: Timestamp) -> String {
    TimeZone::system()
        .to_datetime(t)
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

pub(super) fn summary(ctx: &Context<'_>, k: &Key, db: Option<&SqliteLedger>) -> io::Result<String> {
    if k.limits.as_slice().is_empty() {
        return Ok("-".into());
    }
    let mut out = Vec::new();
    for s in statuses(ctx, k, db)? {
        let mut words = vec![];
        if s.limit.tokens > 0 {
            words.push(format!("{}/{} tokens", s.tokens, s.limit.tokens));
        }
        if s.limit.cost > 0. {
            words.push(format!("${:.2}/${:.2}", s.cost, s.limit.cost));
        }
        words.push(period(s.limit));
        if s.spent() {
            let reset = TimeZone::system().to_datetime(s.window.reset);
            words.push(format!("(spent until {})", reset.strftime("%m-%d %H:%M")));
        }
        out.push(words.join(" "));
    }
    Ok(out.join("; "))
}

pub(super) fn report(ctx: &Context<'_>, k: &Key) -> io::Result<String> {
    let db = ledger(ctx, std::slice::from_ref(k))?;
    let all = statuses(ctx, k, db.as_ref())?;
    if all.is_empty() {
        return Ok(format!("{}: no limit\n", safe(&k.name)));
    }
    let mut text = format!("Key\t{} ({})\n", safe(&k.name), k.id);
    for (i, s) in all.iter().enumerate() {
        if all.len() > 1 {
            text.push_str(&format!(
                "\nLimit {}\t{}, all must have something left\n",
                i + 1,
                period(s.limit)
            ));
        }
        let reset = local(s.window.reset);
        text.push_str(&format!(
            "Window\t{}, {} – {reset} (local time)\n",
            period(s.limit),
            local(s.window.start)
        ));
        text.push_str(&format!("Tokens\t{} used", s.tokens));
        if s.limit.tokens > 0 {
            let reads = if s.limit.cache_reads {
                ", and cache reads"
            } else {
                ""
            };
            text.push_str(&format!(
                " of {}, {} left (input, output and cache writes{reads})\n",
                s.limit.tokens,
                s.tokens_left()
            ));
        } else {
            text.push_str(", no cap\n");
        }
        text.push_str(&format!("Cost\t${:.2} used", s.cost));
        if s.limit.cost > 0. {
            text.push_str(&format!(
                " of ${:.2}, ${:.2} left",
                s.limit.cost,
                s.cost_left()
            ));
        } else {
            text.push_str(", no cap");
        }
        text.push_str(" (estimate");
        if s.unpriced > 0 {
            text.push_str(&format!(
                ", {} calls without a known price not in it",
                s.unpriced
            ));
        }
        text.push_str(")\nState\t");
        if s.spent() {
            text.push_str(&format!("spent: requests are refused until {reset}\n"));
        } else {
            text.push_str("open\n");
        }
    }
    Ok(text)
}

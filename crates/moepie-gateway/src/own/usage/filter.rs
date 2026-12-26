use super::{Call, Time};
use moepie_core::usage::{Error, Filter, Record};
use std::time::Duration;

pub(crate) fn duration(raw: &str) -> Option<Duration> {
    let mut rest = raw.strip_prefix('+').unwrap_or(raw);
    let mut seconds = 0.;
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let n = rest[..end].parse::<f64>().ok()?;
        let (unit, factor) = [
            ("ns", 1e-9),
            ("us", 1e-6),
            ("µs", 1e-6),
            ("μs", 1e-6),
            ("ms", 0.001),
            ("s", 1.),
            ("m", 60.),
            ("h", 3600.),
        ]
        .into_iter()
        .find(|(unit, _)| rest[end..].starts_with(unit))?;
        seconds += n * factor;
        rest = &rest[end + unit.len()..];
    }
    let d = Duration::try_from_secs_f64(seconds).ok()?;
    (!d.is_zero() && d.as_nanos() <= i64::MAX as u128).then_some(d)
}
fn period(raw: &str, t: Time<'_>) -> Result<(String, Filter), Error> {
    if raw == "all" {
        return Ok((raw.into(), Filter::default()));
    }
    if let Some(d) = raw.strip_prefix("last:").and_then(duration)
        && let Ok(from) = t.now.checked_sub(d)
    {
        return Ok((
            raw.into(),
            Filter {
                from: Some(from),
                ..Default::default()
            },
        ));
    }
    if let Some((a, b)) = raw.split_once("..")
        && a <= b
        && a.len() == 10
        && b.len() == 10
        && let (Ok(a), Ok(b)) = (a.parse(), b.parse())
    {
        return Ok((raw.into(), Filter::days(a, b, t.zone)?));
    }
    let (name, days) = match raw {
        "today" => ("today", 1),
        "7d" => ("7d", 7),
        _ => ("30d", 30),
    };
    let mut filter = Filter::calendar(t.now, days, t.zone)?;
    filter.to = None;
    Ok((name.into(), filter))
}
pub(super) fn purpose(kind: &str) -> String {
    let name = match kind {
        "" => return "unmarked".into(),
        "auto_review" | "guardian_review" => "guardian",
        "memgen" | "memory" => "memory_consolidation",
        "thread_title_reconsideration" | "title_generation" | "title" => "thread_title",
        "thread_spawn" | "agent_job" => "collab_spawn",
        "ambient_suggestion_safety" => "ambient_suggestions",
        other => other,
    };
    format!("kind:{name}")
}
#[derive(Clone)]
pub(super) struct Query<'a> {
    pub filter: Filter,
    pub period: String,
    pub group: String,
    pub offset: usize,
    pub limit: usize,
    pub day: String,
    pub via: String,
    pub summary: bool,
    pub(super) call: Call<'a>,
    needle: String,
}
impl<'a> Query<'a> {
    pub fn new(call: Call<'a>, time: Time<'_>, summary: bool) -> Result<Self, Error> {
        let (period, mut filter) = period(&call.query("period"), time)?;
        let get = |k| {
            if summary {
                String::new()
            } else {
                call.query(k)
            }
        };
        let option = |k| match get(k) {
            s if s.is_empty() => None,
            s => Some(s),
        };
        let nullable = |k| option(k).map(|s| if s == "none" { String::new() } else { s });
        filter.caller_key_id = call
            .held()
            .map(|w| w.key_id.clone())
            .or_else(|| nullable("callerKey"));
        filter.session = nullable("session");
        filter.model = option("model");
        filter.provider = option("provider");
        filter.route_id = get("route").parse().ok().filter(|n| *n != 0);
        filter.provider_account = option("account");
        let group = option("group")
            .filter(|s| matches!(s.as_str(), "agent" | "model" | "session"))
            .unwrap_or_default();
        let via = option("via")
            .filter(|s| matches!(s.as_str(), "through" | "direct" | "reported"))
            .unwrap_or_default();
        let offset = get("offset").parse().unwrap_or(0);
        let limit = get("limit")
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .unwrap_or(100)
            .min(500);
        Ok(Self {
            filter,
            period,
            group,
            offset,
            limit,
            day: get("day"),
            via,
            summary,
            call,
            needle: get("q").trim().to_lowercase(),
        })
    }
    pub fn matches(&self, r: &Record, agent: &str, swapped: bool) -> bool {
        if self.summary {
            return !matches!(r.source.as_str(), "log" | "probe" | "mcp" | "search");
        }
        let q = |key| self.call.query(key);
        let keep = |key, v: &str| {
            let s = q(key);
            s.is_empty() || s == v || s == "none" && v.is_empty()
        };
        let requested = if r.requested.is_empty() {
            &r.model
        } else {
            &r.requested
        };
        let computer = match q("computer").as_str() {
            "" => true,
            "this" => r.computer.is_empty(),
            "others" => !r.computer.is_empty(),
            name => name == r.computer,
        };
        computer
            && keep("agent", agent)
            && keep("requested", requested)
            && keep("purpose", &purpose(&r.kind))
            && (q("failed") != "1" || r.failed() && !r.handed_on)
            && (q("retried") != "1" || !r.failed() && !r.handed_on && r.tries > 1)
            && (q("mismatch") != "1" || swapped)
            && (self.needle.is_empty()
                || [
                    &r.requested,
                    &r.model,
                    &r.served,
                    &r.upstream,
                    &r.provider,
                    &r.host,
                    &r.session,
                    &r.effort,
                    &r.session_provider,
                    &r.session_account,
                    &r.provider_key_id,
                    &r.provider_key_name,
                    r.account(),
                    &r.caller_key_id,
                    &r.caller_key_name,
                ]
                .iter()
                .any(|s| s.to_lowercase().contains(&self.needle)))
    }
}

use super::super::duration;
use super::{Call, Time};
use moepie_core::usage::{Error, Filter, Record};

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
                to: t.now.checked_add(std::time::Duration::from_nanos(1)).ok(),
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
    // Keep the next local midnight as an exclusive bound, as on /me.
    Ok((name.into(), Filter::calendar(t.now, days, t.zone)?))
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
    pub summary: bool,
    pub call: Call<'a>,
    fields: std::collections::HashMap<String, String>,
    route: i64,
    needle: String,
}
impl<'a> Query<'a> {
    pub fn new(call: Call<'a>, time: Time<'_>, summary: bool) -> Result<Self, Error> {
        let mut fields = std::collections::HashMap::new();
        for (k, v) in
            url::form_urlencoded::parse(call.request.uri().query().unwrap_or_default().as_bytes())
        {
            if !summary || k == "period" {
                fields
                    .entry(k.into_owned())
                    .or_insert_with(|| v.into_owned());
            }
        }
        let get = |k: &str| fields.get(k).map_or("", String::as_str);
        let (period, mut filter) = period(get("period"), time)?;
        // Only this predicate is an authorization boundary. No facet may clear it.
        filter.caller_key_id = call.held().map(|w| w.key_id.clone());
        let group = match get("group") {
            g @ ("agent" | "model" | "session") => g,
            _ => "",
        };
        Ok(Self {
            filter,
            period,
            group: group.into(),
            offset: get("offset").parse().unwrap_or(0),
            limit: get("limit")
                .parse::<usize>()
                .ok()
                .filter(|n| *n > 0)
                .unwrap_or(100)
                .min(500),
            day: get("day").into(),
            route: get("route").parse().unwrap_or(0),
            needle: get("q").trim().to_lowercase(),
            call,
            summary,
            fields,
        })
    }
    fn get(&self, k: &str) -> &str {
        self.fields.get(k).map_or("", String::as_str)
    }
    pub fn mismatch(&self) -> bool {
        self.get("mismatch") == "1"
    }
    pub fn selections(&self, r: &Record, agent: &str, via: &str, swapped: bool) -> Selection {
        let q = |k: &str| self.get(k);
        let keep = |k: &str, v: &str| q(k).is_empty() || q(k) == v;
        let nullable = |k: &str, v: &str| keep(k, v) || q(k) == "none" && v.is_empty();
        let computer = match q("computer") {
            "" => true,
            "this" => r.computer.is_empty(),
            "others" => !r.computer.is_empty(),
            name => name == r.computer,
        };
        let via = !matches!(q("via"), "through" | "direct" | "reported") || via == q("via");
        let common = nullable("session", &r.session)
            && (self.route == 0 || self.route == r.route_id)
            && nullable("requested", requested(r))
            && keep("account", r.account())
            && (q("purpose").is_empty() || q("purpose") == purpose(&r.kind))
            && (q("failed") != "1" || r.failed() && !r.handed_on)
            && (q("retried") != "1" || !r.failed() && !r.handed_on && r.tries > 1)
            && self.search(r);
        let agent = nullable("agent", agent);
        let model = keep("model", &r.model);
        let provider = keep("provider", &r.provider);
        let caller = self.filter.caller_key_id.is_some() || nullable("callerKey", &r.caller_key_id);
        let matched = common && agent && model && provider && caller;
        let swap = !self.mismatch() || swapped;
        let other = common && swap && computer && via;
        Selection {
            split_day: !self.day.is_empty(),
            chart: matched && computer && via && swap,
            computer: matched && via && swap,
            via: matched && computer && swap,
            group: matched && computer && via,
            facets: [
                other && agent && model && caller,
                other && provider && model && caller,
                other && agent && provider && caller,
                other && agent && caller,
                other && agent && model && provider,
            ],
        }
    }
    fn search(&self, r: &Record) -> bool {
        self.needle.is_empty()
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
            .any(|s| s.to_lowercase().contains(&self.needle))
    }
}

pub(super) fn requested(r: &Record) -> &str {
    if r.requested.is_empty() {
        &r.model
    } else {
        &r.requested
    }
}
pub(super) struct Selection {
    pub split_day: bool,
    pub chart: bool,
    pub computer: bool,
    pub via: bool,
    pub group: bool,
    pub facets: [bool; 5],
}

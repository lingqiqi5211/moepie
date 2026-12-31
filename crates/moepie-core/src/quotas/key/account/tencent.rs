use super::{
    Card, Failure, Request, Source, Team, Timestamp, head, hex, mac, request, response_error, sha,
};
use crate::{
    clock::TimeZone,
    quotas::key::{count, number, plan::term, rows, text, time},
};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};

use moepie_protocol::vendor::TENCENT_USAGE_HOST as HOST;
const CONTENT: &str = "application/json; charset=utf-8";

pub(super) fn request_plan(
    src: &Source,
    (id, secret): (&str, &str),
    now: Timestamp,
    team: Option<&str>,
) -> Result<Request, Failure> {
    let (action, payload) = team.map_or_else(
        || ("DescribeTokenPlanList", json!({"Limit":100,"Offset":0})),
        |id| ("DescribeTokenPlan", json!({"TeamId":id})),
    );
    let bytes = serde_json::to_vec(&payload).map_err(|_| Failure::Unavailable)?;
    let stamp = now.as_second().to_string();
    let date = now.strftime("%Y-%m-%d").to_string();
    let signed = "content-type;host;x-tc-action";
    let body = sha(&bytes);
    let canonical = format!(
        "POST\n/\n\ncontent-type:{CONTENT}\nhost:{HOST}\nx-tc-action:{}\n\n{signed}\n{body}",
        action.to_ascii_lowercase()
    );
    let scope = format!("{date}/tokenhub/tc3_request");
    let challenge = format!(
        "TC3-HMAC-SHA256\n{stamp}\n{scope}\n{}",
        sha(canonical.as_bytes())
    );
    let date_key = mac(format!("TC3{secret}").as_bytes(), &date);
    let service_key = mac(date_key.as_ref(), "tokenhub");
    let derived = mac(service_key.as_ref(), "tc3_request");
    let signature = hex(mac(derived.as_ref(), &challenge).as_ref());
    let auth = format!(
        "TC3-HMAC-SHA256 Credential={id}/{scope}, SignedHeaders={signed}, Signature={signature}"
    );
    let mut req = request(HOST, CONTENT, bytes)?;
    for (name, value) in [
        ("x-tc-action", action),
        ("x-tc-version", "2026-03-22"),
        ("x-tc-region", src.region.as_str()),
        ("x-tc-timestamp", &stamp),
        ("authorization", &auth),
    ] {
        head(&mut req, name, value)?;
    }
    Ok(req)
}

pub(super) fn teams(body: &Value) -> Result<Vec<Team>, Failure> {
    response_error(body)?;
    let mut seen = HashSet::new();
    let teams: Vec<_> = rows(&body["Response"]["TokenPlanSet"])
        .filter_map(|row| {
            let id = text(&row["TeamId"]);
            (!id.is_empty() && id.len() <= 128 && seen.insert(id)).then(|| Team {
                id: id.into(),
                row: row.clone(),
            })
        })
        .take(100)
        .collect();
    if teams.is_empty() {
        Err(Failure::Unavailable)
    } else {
        Ok(teams)
    }
}

pub(super) fn card(
    src: &Source,
    team: &Team,
    details: Option<&Value>,
    many: bool,
    now: Timestamp,
) -> Result<Card, Failure> {
    let main = &team.row;
    let details = details
        .filter(|d| response_error(d).is_ok())
        .map(|d| &d["Response"]);
    let field = |name: &str| {
        details
            .map(|r| &r[name])
            .filter(|v| !v.is_null())
            .unwrap_or(&main[name])
    };
    let package = field("PackageInfo");
    let cap = number(&package["CycleQuota"])
        .filter(|n| *n > 0.)
        .or_else(|| number(&package["TotalQuota"]).filter(|n| *n > 0.))
        .ok_or(Failure::Unavailable)?;
    let used = number(&package["TotalUsed"]).ok_or(Failure::Unavailable)?;
    let mut window = term(
        count("Month", used, cap),
        field("TokenSummary"),
        "CycleStartTime",
        "CycleEndTime",
    );
    if window.span.is_zero() {
        window.span = Duration::from_secs(30 * 86400);
    }
    if window.resets_at.is_none() {
        window.resets_at = cycle_end(package, now);
    }
    window.unit = if text(field("ProductType")).eq_ignore_ascii_case("enterprise-auto") {
        "tokens"
    } else {
        "credits"
    }
    .into();
    let mut plan = src.name().to_owned();
    let status = text(field("Status"));
    if !status.is_empty() && !status.eq_ignore_ascii_case("enable") {
        plan = format!("{plan} · {status}");
        let reason = text(field("StopReason"));
        if !reason.is_empty() {
            plan = format!("{plan} ({reason})");
        }
    }
    let name = text(&main["Name"]);
    let user = if !many {
        ""
    } else if name.is_empty() {
        &team.id
    } else {
        name
    };
    Ok(Card {
        kind: "plan".into(),
        user: user.into(),
        plan,
        windows: vec![window],
        ..Card::default()
    })
}

fn cycle_end(package: &Value, now: Timestamp) -> Option<Timestamp> {
    let start = TimeZone::UTC.to_datetime(time(&package["StartTime"])?);
    let expiry = time(&package["ExpireTime"]);
    let unit = text(&package["CycleUnit"]);
    if !unit.is_empty() && !unit.eq_ignore_ascii_case("month") {
        return None;
    }
    let cycle = number(&package["CurrentCycle"])
        .unwrap_or(1.)
        .clamp(1., 1200.) as i32;
    for n in cycle..=1200 {
        let end = TimeZone::UTC
            .to_timestamp(start.checked_add(jiff::Span::new().months(n)).ok()?)
            .ok()?;
        if end > now || n == 1200 {
            return Some(expiry.map_or(end, |at| at.min(end)));
        }
    }
    None
}

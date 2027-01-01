use super::{
    Card, Failure, PlanApi, Request, Source, Timestamp, head, hex, mac, request, response_error,
    sha,
};
use crate::quotas::key::{count, number, percent, rows, text, time};
use serde_json::Value;

use moepie_protocol::vendor::ARK_USAGE_HOST as HOST;
const CONTENT: &str = "application/json";

pub(super) fn request_plan(
    src: &Source,
    (id, secret): (&str, &str),
    now: Timestamp,
) -> Result<Request, Failure> {
    let action = if src.api == PlanApi::ArkAgent {
        "GetAFPUsage"
    } else {
        "GetCodingPlanUsage"
    };
    let query = format!("Action={action}&Version=2024-01-01");
    let bytes = b"{}";
    let mut req = request(HOST, CONTENT, bytes.to_vec())?;
    req.url_mut().set_query(Some(&query));
    let date = now.strftime("%Y%m%d").to_string();
    let stamp = now.strftime("%Y%m%dT%H%M%SZ").to_string();
    let body = sha(bytes);
    let signed = "content-type;host;x-content-sha256;x-date";
    let canonical = format!(
        "POST\n/\n{query}\ncontent-type:{CONTENT}\nhost:{HOST}\nx-content-sha256:{body}\nx-date:{stamp}\n\n{signed}\n{body}"
    );
    let region = &src.region;
    let scope = format!("{date}/{region}/ark/request");
    let challenge = format!(
        "HMAC-SHA256\n{stamp}\n{scope}\n{}",
        sha(canonical.as_bytes())
    );
    let date_key = mac(secret.as_bytes(), &date);
    let region_key = mac(date_key.as_ref(), region);
    let service_key = mac(region_key.as_ref(), "ark");
    let derived = mac(service_key.as_ref(), "request");
    let signature = hex(mac(derived.as_ref(), &challenge).as_ref());
    let auth = format!(
        "HMAC-SHA256 Credential={id}/{scope}, SignedHeaders={signed}, Signature={signature}"
    );
    head(&mut req, "x-date", &stamp)?;
    head(&mut req, "x-content-sha256", &body)?;
    head(&mut req, "authorization", &auth)?;
    Ok(req)
}

pub(super) fn card(src: &Source, body: &Value) -> Result<Card, Failure> {
    response_error(body)?;
    let result = &body["Result"];
    let (windows, tier): (Vec<_>, _) = if src.api == PlanApi::ArkAgent {
        let windows = [
            ("AFPFiveHour", "5 hours", 5),
            ("AFPWeekly", "Weekly", 168),
            ("AFPMonthly", "Month", 720),
        ]
        .into_iter()
        .filter_map(|(field, name, hours)| {
            let row = &result[field];
            let reset = time(&row["ResetTime"]).or_else(|| time(&row["ResetTimestamp"]));
            let Some(used) = number(&row["Percent"]) else {
                let cap = number(&row["Quota"])
                    .or_else(|| number(&row["Total"]))
                    .filter(|n| *n > 0.)?;
                let amounts = count(name, number(&row["Used"])?, cap);
                return Some(crate::quotas::Window {
                    amount: amounts.amount,
                    limit: amounts.limit,
                    ..percent(name, amounts.used, hours, reset)
                });
            };
            Some(percent(name, used, hours, reset))
        })
        .collect();
        (windows, text(&result["Tier"]))
    } else {
        let windows = rows(&result["QuotaUsage"])
            .filter_map(|row| {
                let (name, hours) = match text(&row["Level"]).to_ascii_lowercase().as_str() {
                    "session" => ("5 hours", 5),
                    "weekly" => ("Weekly", 168),
                    "monthly" => ("Month", 720),
                    _ => return None,
                };
                Some(percent(
                    name,
                    number(&row["Percent"])?,
                    hours,
                    time(&row["ResetTimestamp"]),
                ))
            })
            .collect();
        (windows, "")
    };
    if windows.is_empty() {
        return Err(Failure::Unavailable);
    }
    let name = src.name();
    Ok(Card {
        kind: "plan".into(),
        plan: if tier.is_empty() {
            name.into()
        } else {
            format!("{name} {tier}")
        },
        windows,
        ..Card::default()
    })
}

use moepie_core::{
    allowance::{Limit, Window},
    clock::Timestamp,
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashMap, time::Duration};

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Entitlement {
    #[serde(rename = "copilot_plan")]
    pub plan: String,
    #[serde(rename = "access_type_sku")]
    pub sku: String,
    quota_snapshots: HashMap<String, Quota>,
    quota_reset_date_utc: String,
    quota_reset_date: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Quota {
    unlimited: bool,
    has_quota: Option<bool>,
    entitlement: Value,
    quota_remaining: Value,
    percent_remaining: Option<f64>,
    overage_permitted: bool,
    quota_reset_at: Value,
}

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|n| n.is_finite())
}

impl Entitlement {
    pub fn windows(&self) -> Vec<Window> {
        let managed = matches!(
            self.plan.to_ascii_lowercase().as_str(),
            "business" | "enterprise"
        );
        let reset = self
            .quota_reset_date_utc
            .parse::<Timestamp>()
            .ok()
            .or_else(|| format!("{}T00:00:00Z", self.quota_reset_date).parse().ok());
        let mut windows = Vec::new();
        let mut unlimited = Vec::new();
        for (id, name) in [
            ("chat", "Chat requests"),
            ("completions", "Completions"),
            ("premium_interactions", "Premium requests"),
        ] {
            let Some(q) = self.quota_snapshots.get(id) else {
                continue;
            };
            let premium = id == "premium_interactions";
            let spent_pool = premium && q.has_quota == Some(false) && q.unlimited;
            let mut w = Window {
                limit: Limit {
                    name: name.into(),
                    ..Default::default()
                },
                ..Default::default()
            };
            if q.unlimited && !spent_pool {
                w.aside = true;
                w.unlimited = true;
                unlimited.push(w);
                continue;
            }
            w.limit.resets = number(&q.quota_reset_at)
                .filter(|n| *n > 0.)
                .and_then(|n| Timestamp::from_second(n as i64).ok())
                .or(reset);
            w.limit.span = Duration::from_secs(30 * 86400);
            w.aside = id == "completions" || premium && q.overage_permitted && !managed;
            if spent_pool {
                w.limit.used = 100.;
            } else if let Some(total) = number(&q.entitlement) {
                if total <= 0. {
                    continue;
                }
                if let Some(remaining) = number(&q.quota_remaining) {
                    let used = (total - remaining).max(0.);
                    w.limit.used = (100. * used / total).min(100.);
                    w.limit.amount = used;
                    w.limit.of = total;
                } else if let Some(percent) = q.percent_remaining {
                    w.limit.used = (100. - percent).clamp(0., 100.);
                } else {
                    continue;
                }
            } else if let Some(percent) = q.percent_remaining {
                w.limit.used = (100. - percent).clamp(0., 100.);
            } else {
                continue;
            }
            windows.push(w);
        }
        windows.extend(unlimited);
        windows
    }
}

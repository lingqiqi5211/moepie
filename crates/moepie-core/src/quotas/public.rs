//! Known nested fields in the 0.1.x wire and snapshot formats.
use super::{no, null_default, optional_time, zero};
use crate::clock::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BalancePart {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BalanceTrend {
    #[serde(deserialize_with = "null_default")]
    pub points: Vec<BalancePoint>,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub fit_from: Option<Timestamp>,
    #[serde(skip_serializing_if = "zero")]
    pub fit_start: f64,
    #[serde(skip_serializing_if = "zero")]
    pub fit_now: f64,
    #[serde(skip_serializing_if = "zero")]
    pub per_day: f64,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub runs_out: Option<Timestamp>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub currency: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BalancePoint {
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
    pub amount: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ResetCredits {
    pub count: i64,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
    #[serde(skip_serializing_if = "no")]
    pub by_window: bool,
    #[serde(skip_serializing_if = "zero_count")]
    pub five_hour: i64,
    #[serde(skip_serializing_if = "zero_count")]
    pub weekly: i64,
    #[serde(skip_serializing_if = "no")]
    pub team: bool,
    #[serde(
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub each: Vec<ResetCard>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ResetCard {
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub window: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ResetUse {
    pub user: String,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
    pub why: String,
    #[serde(skip_serializing_if = "zero_count")]
    pub windows: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DailyCredits {
    pub since: String,
    #[serde(deserialize_with = "null_default")]
    pub days: Vec<DayCredits>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub window: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub unit: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DayCredits {
    pub day: String,
    pub used: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Checkin {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub user: String,
    pub day: String,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
    pub outcome: String,
    #[serde(skip_serializing_if = "zero")]
    pub credit: f64,
    #[serde(skip_serializing_if = "zero_count")]
    pub streak: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub msg: String,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
    #[serde(skip_serializing_if = "no")]
    pub offline: bool,
    #[serde(skip_serializing_if = "zero_count")]
    pub tries: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub by: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WindowRouted {
    pub calls: i64,
    #[serde(skip_serializing_if = "zero_count")]
    pub direct_calls: i64,
    pub tokens: i64,
    #[serde(skip_serializing_if = "zero_count")]
    pub cache_read: i64,
    #[serde(skip_serializing_if = "zero_count")]
    pub cache_write: i64,
    #[serde(skip_serializing_if = "zero")]
    pub cost: f64,
    #[serde(skip_serializing_if = "no")]
    pub priced: bool,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub since: Option<Timestamp>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowHolds {
    pub tokens: i64,
    #[serde(skip_serializing_if = "zero")]
    pub cost: f64,
    pub priced: bool,
    pub used: f64,
    #[serde(skip_serializing_if = "no")]
    pub delta: bool,
    pub routed: WindowRouted,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub since: Option<Timestamp>,
    #[serde(skip_serializing_if = "zero")]
    pub outside: f64,
    #[serde(skip_serializing_if = "no")]
    pub low: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WindowSpend {
    pub cost: f64,
    #[serde(skip_serializing_if = "zero")]
    pub per_m: f64,
    pub used: f64,
    #[serde(skip_serializing_if = "zero")]
    pub outside: f64,
    pub readings: i64,
    pub calls: i64,
    pub r2: f64,
    pub sure: String,
    #[serde(with = "optional_time", skip_serializing_if = "Option::is_none")]
    pub since: Option<Timestamp>,
}

fn zero_count(value: &i64) -> bool {
    *value == 0
}

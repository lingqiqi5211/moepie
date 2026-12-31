//! Raw readings only. F1 owns aggregation, scheduling and routing decisions.
use super::*;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub provider: String,
    pub account: String,
    pub binding: String,
    pub proxy: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global: Option<ProxyPolicy>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Reading {
    pub plan: String,
    pub user: String,
    pub until: String,
    pub balance: String,
    pub renew: String,
    pub sign_in: String,
    pub failed: bool,
    pub resets: Option<Resets>,
    pub windows: Vec<Window>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Resets {
    pub count: f64,
    pub until: String,
    pub by_window: bool,
    pub five_hour: f64,
    pub weekly: f64,
    pub team: bool,
    pub each: Vec<Card>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    pub until: String,
    pub window: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Window {
    pub name: String,
    pub used: Option<f64>,
    pub balance: Option<f64>,
    pub display: String,
    pub amount: f64,
    pub limit: f64,
    pub unit: String,
    pub span: f64,
    pub model: String,
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub pool: String,
    #[serde(default)]
    pub credits: bool,
    pub models: Vec<String>,
    pub not_models: Vec<String>,
    pub aside: bool,
    pub resets_at: String,
    pub reset_secs: f64,
    pub runs_out_at: String,
    pub runs_out: f64,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Claimed,
    Done,
    Ineligible,
    Inactive,
    Captcha,
    Failed,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reward {
    pub outcome: Outcome,
    pub credit: f64,
    pub streak: f64,
    pub until: String,
}

impl Snapshot {
    pub async fn usage(&self, params: Target, end: Instant) -> Result<Reading> {
        self.ask(
            end,
            |v, id| ToHost::Usage { v, id, params },
            |reply| match reply {
                FromHost::Usage { reading, .. } => Some(*reading),
                _ => None,
            },
        )
        .await
    }
    pub async fn checkin(&self, params: Target, end: Instant) -> Result<Reward> {
        self.ask(
            end,
            |v, id| ToHost::Checkin { v, id, params },
            |reply| match reply {
                FromHost::Checkin { reward, .. } => Some(reward),
                _ => None,
            },
        )
        .await
    }
}

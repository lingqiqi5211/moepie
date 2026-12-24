//! A reading supplied by the caller. Percentages run from zero to 100.
use jiff::Timestamp;
use std::{sync::Arc, time::Duration};
pub const FRESH_PACE: f64 = 100.0 / 168.0;
pub type Matcher = Arc<dyn Fn(&str) -> bool + Send + Sync>;
#[derive(Default, Clone)]
pub struct Limit {
    pub used: f64,
    pub resets: Option<Timestamp>,
    pub span: Duration,
    pub model: String,
    pub amount: f64,
    pub of: f64,
    pub unit: String,
    pub matches: Option<Matcher>,
    pub partial: bool,
    pub name: String,
    pub runs_out: Option<Timestamp>,
    pub credits: bool,
    pub balance: Option<f64>,
}
#[derive(Default, Clone)]
pub struct Window {
    pub limit: Limit,
    pub aside: bool,
    pub text: bool,
    pub family: bool,
    pub reset_secs: u64,
}
#[derive(Default, Clone)]
pub struct Allowance {
    pub limits: Vec<Limit>,
    pub reset_runs_out: Option<Timestamp>,
    pub reset_lead: Duration,
}
impl Allowance {
    pub fn from_windows(_windows: Vec<Window>, _now: Timestamp) -> Self {
        todo!()
    }
    pub fn on_credits(&self) -> bool {
        todo!()
    }
    pub fn week_used_up(&self, _now: Timestamp) -> bool {
        todo!()
    }
    pub fn restarts(&self, _now: Timestamp) -> Option<Timestamp> {
        todo!()
    }
    pub fn for_model(&self, _model: &str, _now: Timestamp) -> (f64, Vec<Option<Timestamp>>) {
        todo!()
    }
    pub fn fullest(&self, _model: &str, _now: Timestamp) -> Option<Timestamp> {
        todo!()
    }
    pub fn count(&self, _model: &str, _now: Timestamp) -> (f64, f64, &str) {
        todo!()
    }
    pub fn renewal(&self, _model: &str, _now: Timestamp) -> Vec<Option<Timestamp>> {
        todo!()
    }
    pub fn unreached(&self, _model: &str, _now: Timestamp) -> usize {
        todo!()
    }
    pub fn left(&self, _model: &str) -> Option<(f64, &str)> {
        todo!()
    }
    pub fn lapse(&self, _model: &str, _now: Timestamp) -> Option<Timestamp> {
        todo!()
    }
    pub fn full(&self, _model: &str, _share: f64, _now: Timestamp) -> Option<Timestamp> {
        todo!()
    }
    pub fn pooled(&self, _model: &str, _share: f64, _now: Timestamp) -> bool {
        todo!()
    }
    pub fn pace(&self, _model: &str, _now: Timestamp) -> (f64, Option<Timestamp>) {
        todo!()
    }
}

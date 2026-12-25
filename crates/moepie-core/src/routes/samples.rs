use crate::usage::{CompletedCall, Decode};
use jiff::Timestamp;

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct Speed {
    pub ttft_ms: f64,
    pub tps: f64,
}
impl Speed {
    pub fn estimate_ms(self, _median_tps: f64) -> f64 {
        unimplemented!()
    }
}

#[derive(Default)]
pub struct Samples {}
impl Samples {
    pub fn note(
        &mut self,
        _key: &str,
        _model: &str,
        _ttft_ms: i64,
        _decode: Option<Decode>,
        _now: Timestamp,
    ) {
        unimplemented!()
    }
    pub fn completed(&mut self, _key: &str, _model: &str, _call: &CompletedCall, _now: Timestamp) {
        unimplemented!()
    }
    pub fn speed(&self, _key: &str, _model: &str, _now: Timestamp) -> Speed {
        unimplemented!()
    }
    pub fn served(&mut self, _key: &str, _tokens: i64, _now: Timestamp) {
        unimplemented!()
    }
    pub fn tokens(&self, _key: &str, _now: Timestamp) -> f64 {
        unimplemented!()
    }
}

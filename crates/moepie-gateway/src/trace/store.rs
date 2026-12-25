use super::*;
use moepie_core::clock::Clock;
use std::sync::Arc;
#[derive(Clone)]
pub struct Trace {
    _private: (),
}
#[must_use]
pub struct Request {
    _private: (),
}
impl Trace {
    pub fn new(_clock: Arc<dyn Clock>) -> Self {
        unimplemented!()
    }
    pub fn bounded(_clock: Arc<dyn Clock>, _keep: usize, _bytes: usize) -> Self {
        unimplemented!()
    }
    pub fn begin(&self, _start: Start<'_>) -> Request {
        unimplemented!()
    }
    pub fn busy(&self) -> Busy {
        unimplemented!()
    }
    pub fn lane_busy(&self, _lane: &Lane) -> usize {
        unimplemented!()
    }
}
impl Request {
    pub fn id(&self) -> u64 {
        unimplemented!()
    }
    pub fn phase(&mut self, _phase: &'static str) {
        unimplemented!()
    }
    pub fn show(&mut self, _model: &str) {
        unimplemented!()
    }
    pub fn routed(&mut self, _plan: Plan) {
        unimplemented!()
    }
    pub fn skip(&mut self, _lane: Lane, _reason: Skip) {
        unimplemented!()
    }
    pub fn attempt(&mut self, _lane: Lane) {
        unimplemented!()
    }
    pub fn end_attempt(&mut self, _result: ResultInfo) {
        unimplemented!()
    }
    pub fn finish(self, _result: ResultInfo) {
        unimplemented!()
    }
}

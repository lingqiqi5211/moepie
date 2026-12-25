//! Request-local pre-routing accounting. Times are elapsed since admission.
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    Body,
    BodyRoom,
    Queue,
    Classifier,
    Masking,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Timeout {
    Body,
    Unknown,
    Total,
}
impl Timeout {
    pub fn status(self) -> u16 {
        if self == Self::Body { 408 } else { 504 }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Check {
    pub show: bool,
    pub timeout: Option<Timeout>,
    pub next: Option<Duration>,
    pub queued: Duration,
    pub reading: Duration,
    pub unknown: Duration,
}

#[derive(Default)]
pub struct Waiting {
    _private: (),
}
impl Waiting {
    pub fn new(_length: Option<u64>) -> Self {
        Self::default()
    }
    pub fn begin(&mut self, _kind: Wait, _at: Duration) {
        unimplemented!()
    }
    pub fn end(&mut self, _kind: Wait, _at: Duration) {
        unimplemented!()
    }
    pub fn received(&mut self, _bytes: u64) {
        unimplemented!()
    }
    pub fn check(&mut self, _at: Duration) -> Check {
        unimplemented!()
    }
    pub fn stop(&mut self) {
        unimplemented!()
    }
}

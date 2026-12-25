//! Gateway-owned state across catalog generations. Times are Unix milliseconds.
use crate::{
    plan::Candidate,
    session::{SessionKey, Turn},
};
use moepie_protocol::ir::Usage;
use std::path::PathBuf;

#[derive(Default)]
pub struct Affinity;

#[derive(Clone, Debug)]
pub struct Answer {
    pub key: String,
    pub model: String,
    pub effort: String,
    pub turn: usize,
    pub at: i64,
    pub read: u64,
    pub written: u64,
    pub stood_in: bool,
}

#[derive(Default)]
pub struct Policy<'a> {
    pub mode: &'a str,
    pub routing: &'a str,
    pub group: bool,
    /// Disable opening reservations for nested or independently routed groups.
    pub independent: bool,
}

#[derive(Debug)]
pub struct Decision {
    pub why: &'static str,
    /// Index in the original plan. Refund via Scheduler::kept before reordering.
    pub kept: Option<usize>,
    pub main: Option<usize>,
}

impl Affinity {
    pub async fn open(_path: PathBuf, _now: i64) -> Self {
        unimplemented!()
    }

    pub fn get(&self, _key: SessionKey, _now: i64) -> Option<Answer> {
        unimplemented!()
    }

    pub fn remember(
        &self,
        _key: SessionKey,
        _candidate: &Candidate,
        _turn: usize,
        _usage: &Usage,
        _stood_in: bool,
        _now: i64,
    ) {
        unimplemented!()
    }

    pub fn forget(&self, _key: SessionKey, _candidate: &Candidate) {
        unimplemented!()
    }

    pub fn decide(
        &self,
        _key: SessionKey,
        _turn: Turn,
        _policy: Policy<'_>,
        _candidates: &[Candidate],
        _now: i64,
    ) -> Decision {
        unimplemented!()
    }

    pub async fn flush(&self) -> std::io::Result<()> {
        unimplemented!()
    }
}

use super::{
    Plan,
    groups::{Group, Member, RuleRequest},
};
use std::collections::HashMap;

/// The gateway identifies a turn and supplies its prior decision, if any.
#[derive(Debug, Clone, Copy, Default)]
pub enum Turn<'a> {
    #[default]
    Start,
    Unseen,
    Held {
        number: usize,
        target: &'a str,
        intent: &'a str,
    },
}

#[derive(Debug, Default, Clone)]
pub struct RuleHit {
    /// One-based rule number. Zero means no match.
    pub number: usize,
    pub targets: Vec<String>,
    pub then: Vec<String>,
    pub use_effort: String,
    pub held: bool,
    pub waits: bool,
    pub grown: bool,
    pub small: Vec<String>,
    pub unready: bool,
    pub instead: String,
}

pub fn decide_rule(
    _group: &Group,
    _query: &RuleRequest,
    _turn: Turn<'_>,
    _previous_input: i64,
    _contexts: &HashMap<String, i64>,
) -> RuleHit {
    unimplemented!()
}

impl Plan {
    /// Apply after any affinity choice. Repeat on the leading nested group
    /// with its relative members and its own rule hit.
    pub fn apply_rule(&mut self, _members: &[Member], _hit: &mut RuleHit, _kept: bool) {
        unimplemented!()
    }
}

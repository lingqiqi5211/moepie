use super::{
    Mode, Scheduler, Seat, Speed,
    groups::{Defaults, Group, Member, Paused, RuleRequest},
};
use crate::{
    allowance::Allowance,
    outage::{Rest, RestTable},
    pricing::PriceLookup,
    providers::Protocol,
};
use jiff::Timestamp;

/// One credential in user order. No raw credentials or headers.
#[derive(Default, Clone)]
pub struct Candidate<'a> {
    /// Stable account or key ID used by RestTable, samples and Sink.
    pub key: &'a str,
    /// Optional distinct legacy pool identity (primary login or single key).
    pub route: &'a str,
    /// Optional distinct concurrency identity (single key).
    pub who: &'a str,
    pub agent: &'a str,
    pub usage_agent: &'a str,
    pub allowance: Option<&'a Allowance>,
    pub weight: i32,
    pub protocol: Option<Protocol>,
    pub native: bool,
    pub free: bool,
    pub spend_credits: bool,
    pub credits_last: bool,
    pub busy: bool,
    pub speed: Option<Speed>,
    /// A caller-supplied exclusion. Unlisted credentials are tried if none list the model.
    pub skip: Option<Skip>,
}

#[derive(Default)]
pub struct Pool<'a> {
    pub routing: &'a str,
    pub sink: bool,
    pub max_accounts: usize,
    pub candidates: Vec<Candidate<'a>>,
}

pub struct Planning<'a> {
    pub now: Timestamp,
    pub rests: &'a RestTable,
    pub prices: Option<&'a dyn PriceLookup>,
    pub defaults: &'a Defaults,
    pub mode: Mode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    Held,
    Capped,
    Disabled,
    Unlisted,
    Planless,
    Unavailable,
    Paused,
    Cooling,
}

#[derive(Clone, Debug)]
pub struct Skipped {
    pub member: Member,
    pub key: String,
    pub reason: Skip,
}

#[derive(Clone, Debug)]
pub struct PlanRow {
    pub member: Member,
    pub who: String,
    pub key: String,
    pub seat: Seat,
    pub routing: String,
    pub rest: Option<Rest>,
    pub sunk: Option<Timestamp>,
    pub busy: bool,
    pub credits_last: bool,
    pub reserve: usize,
    pub aside: bool,
    pub turn: bool,
    pub share: f64,
    pub peak: bool,
}

#[derive(Default, Debug)]
pub struct Plan {
    pub routing: String,
    pub stays: String,
    pub depends: Option<&'static str>,
    pub rows: Vec<PlanRow>,
    pub out: Vec<Skipped>,
    pub paused: Vec<Paused>,
}
impl Plan {
    /// Keep just the earliest recovering probe after all ordering decisions.
    pub fn probe_one(&mut self) {
        unimplemented!()
    }
}
impl Scheduler {
    /// Use the pair from Snapshot::find. Pass the Chat pools and a default
    /// request for an editor preview. Apply rule decisions separately.
    pub fn group<'a>(
        &mut self,
        _g: &Group,
        _members: &[Member],
        _request: &RuleRequest,
        _input: &Planning<'_>,
        _resolve: impl FnMut(&Member) -> Pool<'a>,
    ) -> Plan {
        unimplemented!()
    }
    pub fn provider(&mut self, _member: &Member, _pool: Pool<'_>, _input: &Planning<'_>) -> Plan {
        unimplemented!()
    }
    /// Refund probes and transfer weight after 5d chooses a kept candidate.
    pub fn kept(&mut self, _plan: &Plan, _index: usize) {
        unimplemented!()
    }
    pub fn sink(&mut self, _key: &str, _now: Timestamp) {
        unimplemented!()
    }
    pub fn unsink(&mut self, _key: &str, _all_models: bool) {
        unimplemented!()
    }
    pub fn note_rest(
        &mut self,
        _row: &PlanRow,
        _rest: &Rest,
        _shared_openrouter_free: bool,
        _now: Timestamp,
    ) {
        unimplemented!()
    }
}

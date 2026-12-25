//! Classifier input and shared answers. The caller owns transport and account restrictions.
use moepie_core::{
    clock::Clock,
    routes::groups::{Group, RuleRequest},
};
use serde_json::Value;
use std::{sync::Arc, time::Duration};

pub const ROUTER_AGENT: &str = "magpie-router/1";
#[derive(Clone, Debug, Default)]
pub struct Before {
    pub intent: String,
    pub effort: String,
    pub user: String,
    pub reply: String,
}
#[derive(Clone, Debug, Default)]
pub struct Question {
    pub model: String,
    pub intents: Vec<String>,
    pub previous: Before,
    pub effort: bool,
    pub text: String,
    /// Opaque authorization scope, never a credential.
    pub scope: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    Intent,
    Effort,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Verdict {
    pub intent: String,
    pub effort: String,
    pub score: f64,
    pub sure: f64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Transport,
    Timeout,
    Spent,
    InvalidAnswer,
    Cancelled,
    Resting,
}
#[derive(Clone, Debug, Default)]
pub struct Decision {
    pub verdict: Verdict,
    pub cached: bool,
    pub failure: Option<Failure>,
}
impl Question {
    pub fn for_group(
        _group: &Group,
        _query: &RuleRequest,
        _previous: Before,
        _text: String,
        _think_off: bool,
    ) -> Self {
        unimplemented!()
    }
    pub fn body(&self, _task: Task, _reasoning: &str) -> Value {
        unimplemented!()
    }
    pub fn parse(&self, _intent: &str, _effort: &str) -> Result<Verdict, Failure> {
        unimplemented!()
    }
}
pub struct Classifier {
    _private: (),
}
impl Classifier {
    pub fn new(_clock: Arc<dyn Clock>) -> Self {
        unimplemented!()
    }
    /// Pass the internal user agent on classifier subrequests. Copy verdict.intent into RuleRequest.
    pub async fn classify<F>(
        &self,
        _agent: &str,
        _group: &str,
        _q: &Question,
        _ask: impl FnOnce() -> F,
    ) -> Decision
    where
        F: Future<Output = Result<Verdict, Failure>>,
    {
        unimplemented!()
    }
}
/// Share one wait budget across classifier calls in a single request.
pub struct Budget {
    _private: (),
}
impl Budget {
    pub fn new(_limit: Duration) -> Self {
        unimplemented!()
    }
    pub async fn run<F>(&mut self, _future: F) -> Result<Verdict, Failure>
    where
        F: Future<Output = Result<Verdict, Failure>>,
    {
        unimplemented!()
    }
}

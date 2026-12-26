//! Explain refusals against the same filtered generation used for routing.
use axum::{http::StatusCode, response::Response};
use moepie_core::{
    catalog::{Preferences, Snapshot},
    routes::groups,
};
use moepie_protocol::Protocol;

pub struct Policy<'a> {
    pub preferences: Option<&'a Preferences>,
    pub all: &'a Snapshot,
    pub groups: &'a groups::Snapshot,
}
#[derive(Clone, Copy)]
pub enum Check<'a> {
    Requested(&'a str),
    Count(&'a str),
    Codex(&'a str),
    Resolved(&'a str, &'a str),
}
fn policy(frame: &crate::live::Frame) -> Policy<'_> {
    let generation = &frame.generation;
    Policy {
        preferences: Some(&generation.settings.preferences),
        all: &generation.catalog,
        groups: &generation.groups,
    }
}
pub(crate) fn check_load(frame: &crate::live::Frame, model: &str) -> Option<Response> {
    policy(frame).refusal(Check::Requested(model), Protocol::Responses)
}
pub(crate) fn count(
    frame: &crate::live::Frame,
    model: &str,
    protocol: Protocol,
) -> Option<Response> {
    policy(frame).refusal(Check::Count(model), protocol)
}
pub(crate) fn check(frame: &crate::live::Frame, ask: crate::chat::Ask<'_>) -> Option<Response> {
    if ask.purpose == crate::chat::Purpose::Count {
        return count(frame, ask.model, ask.protocol);
    }
    policy(frame).refusal(Check::Requested(ask.model), ask.protocol)
}
impl Policy<'_> {
    pub fn denied(&self, check: Check<'_>) -> Option<&'static str> {
        let id = match check {
            Check::Requested(id) | Check::Count(id) | Check::Codex(id) | Check::Resolved(_, id) => {
                id.trim()
            }
        };
        if id.is_empty() {
            return None;
        }
        let Some(p) = self.preferences else {
            return Some("model disabled because settings cannot be read");
        };
        if p.disabled_models.is_empty() {
            return None;
        }
        let base = Snapshot::without_window(id);
        let id = Snapshot::without_window(self.groups.member_effort(base).0);
        let disabled = match check {
            Check::Resolved(provider, _) => p.disabled(provider, id),
            Check::Codex(_) => p.disabled("codex", id),
            _ => {
                let group = self.groups.group_for(id);
                let mut name = group.as_deref().unwrap_or(id);
                if matches!(check, Check::Count(_)) {
                    name = self.groups.stand_in(name).unwrap_or(name)
                }
                if let Some((g, ms)) = self.groups.find(name) {
                    return (ms.is_empty() && self.groups.disabled_out(g))
                        .then_some("every model in the routing group is disabled");
                }
                let (pid, model) = name.split_once('/').unwrap_or(("", name));
                if p.disabled(pid, model) {
                    true
                } else if let Some((provider, model)) = self.groups.resolve(name) {
                    p.disabled(&provider, &model)
                } else {
                    self.groups.bare_disabled(name)
                }
            }
        };
        disabled.then_some("model disabled in gateway settings")
    }
    pub fn refusal(&self, check: Check<'_>, protocol: Protocol) -> Option<Response> {
        self.denied(check)
            .map(|message| crate::failure(StatusCode::FORBIDDEN, message, protocol))
    }
}

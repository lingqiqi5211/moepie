//! Use the pre-filter snapshot for resolution. A group absent from the filtered
//! catalog is disabled only if it had members and every one was disabled.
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
        let off = |provider: &str, model: &str| {
            p.disabled(provider, model) || p.disabled(provider, &p.upstream(provider, model))
        };
        let disabled = match check {
            Check::Resolved(provider, _) => off(provider, id),
            Check::Codex(_) => off("codex", id),
            _ => {
                let group = self.groups.group_for(id);
                let name = group.as_deref().unwrap_or(id);
                let name = if matches!(check, Check::Count(_)) {
                    self.groups.stand_in(name).unwrap_or(name)
                } else {
                    name
                };
                if let Some((_, members)) = self.groups.find(name) {
                    return (!members.is_empty()
                        && members.iter().all(|m| off(&m.provider, &m.model)))
                    .then_some("every model in the routing group is disabled");
                }
                if let Some(e) = self.all.resolve(name) {
                    off(&e.provider, &e.model.id)
                } else {
                    let (provider, model) = name.split_once('/').unwrap_or(("", name));
                    off(provider, model)
                        || self.all.models().iter().any(|e| {
                            e.model.id.eq_ignore_ascii_case(name) && off(&e.provider, &e.model.id)
                        })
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

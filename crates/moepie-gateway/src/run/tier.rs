//! Service tier intent and per-seat evidence for the ChatGPT backend.
#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/codex_tier.rs"]
mod tests;

use super::{Candidate, Credential, Protocol, Request};
use crate::{codex::host::Ultra, send::Backend, trace};
use serde_json::value::RawValue;
use std::collections::BTreeMap;

const FAST: &str = "priority";
const ULTRA: &str = "ultrafast";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Intent {
    Unset,
    Fast,
    Ultra,
}

impl Intent {
    pub fn wire(self, ultra: Ultra) -> Option<&'static str> {
        match (self, ultra) {
            (Self::Ultra, Ultra::Unsupported) | (Self::Fast, _) => Some(FAST),
            (Self::Ultra, _) => Some(ULTRA),
            (Self::Unset, _) => None,
        }
    }
}

fn codex(c: &Candidate) -> bool {
    c.provider.id == "codex"
        && matches!(&c.credential, Credential::Account { agent, .. } if agent == "codex")
}

fn same_member(c: &Candidate, other: &Candidate) -> bool {
    codex(other)
        && c.row.member.model == other.row.member.model
        && c.row.member.effort == other.row.member.effort
        && c.row.member.path == other.row.member.path
        && c.row.member.at == other.row.member.at
        && c.fallback == other.fallback
        && c.row.reserve == other.row.reserve
        && c.row.aside == other.row.aside
        && c.row.credits_last == other.row.credits_last
        && c.row.rest.is_some() == other.row.rest.is_some()
}

impl Request {
    pub(super) fn tier(&self, c: &Candidate) -> Intent {
        if self.g.backend.compact() {
            return Intent::Unset;
        }
        let asked = self.row.tier_asked.as_str();
        let (fast, ultra) = self.tier_picks(c);
        match (self.protocol, asked) {
            (Protocol::Gemini, _) => Intent::Unset,
            (Protocol::Chat | Protocol::Responses, ULTRA) => Intent::Ultra,
            _ if ultra => Intent::Ultra,
            (Protocol::Messages, "fast") | (Protocol::Chat | Protocol::Responses, FAST) => {
                Intent::Fast
            }
            _ if fast => Intent::Fast,
            _ => Intent::Unset,
        }
    }

    fn tier_picks(&self, c: &Candidate) -> (bool, bool) {
        if !c.row.member.model.starts_with("gpt-") {
            return (false, false);
        }
        let member = &c.row.member;
        if self.plan.scope != member.id || self.plan.scope.starts_with("group/") {
            return (member.fast, false);
        }
        let settings = &self.frame.generation.settings.preferences;
        let agent = self.agent.trim().to_lowercase();
        let fast = settings
            .fast_picks
            .get(&agent)
            .is_some_and(|ids| ids.contains(&member.id));
        let ultra = fast
            && settings
                .ultra_picks
                .get(&agent)
                .is_some_and(|ids| ids.contains(&member.id));
        (fast || member.fast, ultra)
    }

    pub(super) fn ultra_peer<'a>(
        &self,
        c: &Candidate,
        following: impl Iterator<Item = &'a Candidate>,
        ready: impl Fn(&Candidate) -> bool,
    ) -> Option<usize> {
        if !codex(c)
            || self.relaying()
            || self.plan.pinned.is_some()
            || self.account.known()
            || self
                .plan
                .affinity
                .as_ref()
                .is_some_and(|a| a.why == "strict")
            || self.tier(c) != Intent::Ultra
        {
            return None;
        }
        let host = self.g.services().accounts.as_ref()?;
        let now = self.now();
        if host.codex_ultra(&self.frame, c, now) != Ultra::Unsupported {
            return None;
        }
        following
            .take_while(|other| same_member(c, other))
            .position(|other| {
                c.row.key != other.row.key
                    && ready(other)
                    && self.takes(other)
                    && host.codex_ultra(&self.frame, other, now) == Ultra::Supported
            })
    }
}

pub(super) fn set(body: &[u8], value: &'static str) -> Option<Vec<u8>> {
    let mut fields: BTreeMap<String, &RawValue> = serde_json::from_slice(body).ok()?;
    let tier = serde_json::value::to_raw_value(value).ok()?;
    fields.insert("service_tier".into(), &tier);
    serde_json::to_vec(&fields).ok()
}

// A same-seat re-sign can have evidence from newer credentials. Only touch
// a surviving priority tier so a same-lane repair can still remove the field.
pub(super) fn recheck(intent: Intent, backend: &Backend, sent: &str) -> Option<&'static str> {
    if intent != Intent::Ultra || !matches!(sent, FAST | ULTRA) {
        return None;
    }
    let Backend::Account(attempt) = backend else {
        return None;
    };
    let checkout = attempt.checkout()?;
    intent.wire(checkout.ultra).filter(|w| *w != sent)
}

pub(super) fn sent(backend: &Backend, protocol: Protocol, body: &[u8]) -> String {
    if matches!(
        backend,
        Backend::Account(crate::codex::dispatch::Attempt::Refresh(..))
    ) {
        return String::new();
    }
    wire(protocol, body)
}

pub(super) fn wire(protocol: Protocol, body: &[u8]) -> String {
    #[derive(serde::Deserialize)]
    struct Fields<'a> {
        #[serde(borrow)]
        service_tier: Option<&'a RawValue>,
        #[serde(borrow)]
        speed: Option<&'a RawValue>,
    }
    if protocol == Protocol::Gemini {
        return String::new();
    }
    let Ok(fields) = serde_json::from_slice::<Fields<'_>>(body) else {
        return String::new();
    };
    let read = |raw: Option<&RawValue>| {
        // At most 32 ASCII characters, each escaped as six bytes, plus quotes.
        raw.filter(|r| r.get().len() <= 32 * 6 + 2)
            .and_then(|r| serde_json::from_str::<String>(r.get()).ok())
            .unwrap_or_default()
    };
    trace::tier_fields(protocol, &read(fields.speed), &read(fields.service_tier)).to_owned()
}

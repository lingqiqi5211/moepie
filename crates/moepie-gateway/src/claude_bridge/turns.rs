use moepie_protocol::ir::{Choice, Content, Part, Request, Role, Turn};
use std::collections::{HashMap, HashSet};

/// A completed assistant reply is a candidate boundary for process reuse.
/// The bridge still has to match the prefix and the authorized run scope.
#[cfg(test)]
pub(super) fn next_turn(turns: &[Turn]) -> Option<(&[Turn], &[Turn])> {
    if turns.last()?.role != Role::User {
        return None;
    }
    let last_reply = turns.iter().rposition(|turn| {
        turn.role == Role::Assistant
            && !turn.parts.is_empty()
            && !turn
                .parts
                .iter()
                .any(|part| matches!(part.content, Content::Call { .. }))
    })?;
    let (prefix, tail) = turns.split_at(last_reply + 1);
    let mut calls = HashMap::new();
    for turn in tail {
        for part in &turn.parts {
            match (&part.content, turn.role) {
                (Content::Call { id, .. }, Role::Assistant) => {
                    if id.is_empty() || calls.insert(id.as_str(), false).is_some() {
                        return None;
                    }
                }
                (Content::Result { call_id, .. }, Role::User) => {
                    let delivered = calls.get_mut(call_id.as_str())?;
                    if std::mem::replace(delivered, true) {
                        return None;
                    }
                }
                (Content::Call { .. } | Content::Result { .. }, _) => return None,
                _ => {}
            }
        }
    }
    calls
        .into_values()
        .all(|delivered| delivered)
        .then_some((prefix, tail))
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum CallError {
    Undeclared,
    Duplicate,
    MissingId,
}

#[derive(PartialEq, Eq)]
enum CallState {
    Waiting,
    Delivered,
}

/// Holds the calls issued in one round of a scoped run. Register a call
/// before sending it to the client, so an early result can find its call.
#[derive(Default)]
pub(super) struct PendingTools {
    calls: HashMap<String, CallState>,
}

/// Tool result blocks and the user's own parts from the same request. Keep
/// their distinct contents, including errors and media, across the bridge.
pub(super) struct ToolReply<'a> {
    pub results: Vec<&'a Part>,
    pub user: Vec<&'a Part>,
}

impl PendingTools {
    pub(super) fn register(
        &mut self,
        request: &Request,
        id: &str,
        name: &str,
    ) -> Result<(), CallError> {
        let allowed = match &request.choice {
            Some(Choice::None) => false,
            Some(Choice::Named(tool)) => tool == name,
            _ => true,
        };
        if !allowed || !request.tools.iter().any(|tool| tool.name == name) {
            return Err(CallError::Undeclared);
        }
        if id.is_empty() {
            return Err(CallError::MissingId);
        }
        match self.calls.entry(id.to_owned()) {
            std::collections::hash_map::Entry::Occupied(_) => Err(CallError::Duplicate),
            std::collections::hash_map::Entry::Vacant(call) => {
                call.insert(CallState::Waiting);
                Ok(())
            }
        }
    }

    /// Consume one batch after verifying that it answers the current run.
    /// `None` leaves the pending calls intact for the matching request. The
    /// caller can consider a separately authorized replay of the transcript.
    pub(super) fn claim<'a>(&mut self, turns: &'a [Turn]) -> Option<ToolReply<'a>> {
        let last_assistant = turns
            .iter()
            .rposition(|turn| turn.role == Role::Assistant)?;
        let mut reply = ToolReply {
            results: Vec::new(),
            user: Vec::new(),
        };
        let mut claimed = HashSet::new();
        for part in turns[last_assistant + 1..]
            .iter()
            .flat_map(|turn| &turn.parts)
        {
            if let Content::Result { call_id, .. } = &part.content {
                if self.calls.get(call_id) != Some(&CallState::Waiting) || !claimed.insert(call_id)
                {
                    return None;
                }
                reply.results.push(part);
            } else {
                reply.user.push(part);
            }
        }
        if claimed.is_empty() {
            return None;
        }
        for id in claimed {
            self.calls.insert(id.clone(), CallState::Delivered);
        }
        Some(reply)
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_turns.rs"]
mod tests;

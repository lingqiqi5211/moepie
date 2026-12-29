//! Validate the explicit, current request before interpreting a tool result.
use super::{Invocation, Mode, interactive, launch, tool_round::result_part};
use moepie_protocol::ir::{Content, Role, Turn};
use std::collections::HashSet;

pub(super) struct ToolHistory<'a> {
    pub tail: &'a Turn,
    pub ids: Vec<&'a str>,
    pub supplement: bool,
}

impl<'a> ToolHistory<'a> {
    pub(super) fn validate(call: &'a Invocation) -> Option<Self> {
        let turns = &call.request.turns;
        let (tail, prefix) = turns.split_last()?;
        if tail.role != Role::User || prefix.first()?.role != Role::User {
            return None;
        }
        let mut pending = HashSet::new();
        let mut seen = HashSet::new();
        let mut explicit = call.tool_result_ids.iter().map(String::as_str);
        for turn in turns {
            if turn.role == Role::Assistant && !pending.is_empty() {
                return None;
            }
            for part in &turn.parts {
                match &part.content {
                    Content::Call { id, name, .. }
                        if turn.role == Role::Assistant
                            && !id.is_empty()
                            && !name.is_empty()
                            && seen.insert(id.as_str()) =>
                    {
                        pending.insert(id.as_str());
                    }
                    Content::Result { call_id, parts, .. }
                        if turn.role == Role::User
                            && pending.remove(call_id.as_str())
                            && explicit.next() == Some(call_id.as_str())
                            && parts
                                .iter()
                                .all(|part| result_part(&part.content).is_some()) => {}
                    Content::Call { .. } | Content::Result { .. } => return None,
                    _ => {}
                }
            }
        }
        let ids: Vec<_> = tail
            .parts
            .iter()
            .filter_map(|part| match &part.content {
                Content::Result { call_id, .. } => Some(call_id.as_str()),
                _ => None,
            })
            .collect();
        if !pending.is_empty() || explicit.next().is_some() || ids.is_empty() {
            return None;
        }
        let supplement = ids.len() != tail.parts.len();
        if supplement
            && tail
                .parts
                .iter()
                .any(|part| !matches!(part.content, Content::Text(_) | Content::Result { .. }))
        {
            return None;
        }
        Some(Self {
            tail,
            ids,
            supplement,
        })
    }

    pub(super) fn can_rebuild(call: &Invocation) -> bool {
        match call.mode {
            Mode::Interactive => interactive::prompt(&call.request, false).is_ok(),
            Mode::Print => launch::print_input(call, false).is_ok(),
        }
    }
}

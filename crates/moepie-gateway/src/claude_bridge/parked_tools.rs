//! Own parked tool exchanges and record why recently issued results cannot
//! reach their original process.
use super::{
    Invocation, Proxy,
    history::{History, Scope, Settings},
    native::Pipe,
    runs::Ticket,
    tool_history::ToolHistory,
    tool_round::result_part,
    tool_wire,
    turns::PendingTools,
};
use moepie_protocol::ir::Content;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    io,
    sync::{Arc, Mutex, Weak},
};
use tokio::{sync::oneshot, time::Instant};

const RECENT_SLOTS: usize = 1024;

#[derive(Default)]
pub(super) struct Parked(Mutex<Slots>);

#[derive(Default)]
struct Slots {
    live: HashMap<Scope, Slot>,
    recent: VecDeque<Closed>,
}

pub(super) struct Slot {
    pub nonce: String,
    pub due: Instant,
    pub ids: Vec<String>,
    pub history: History,
    pub settings: Settings,
    pub proxy: Weak<dyn Proxy>,
    pub pending: PendingTools,
    pub ticket: Ticket,
    pub resume: oneshot::Sender<Resume>,
}

pub(super) struct Resume {
    pub output: Pipe,
    pub results: HashMap<String, Value>,
    pub history: History,
}

pub(super) enum Continuation {
    Resumed(Ticket),
    Restart(Option<Ticket>),
    Rejected,
}

struct Closed {
    scope: Scope,
    ids: Vec<String>,
    history: History,
    settings: Settings,
    expired: Option<Ticket>,
}

pub(super) struct Parking<'a> {
    table: &'a Parked,
    scope: Scope,
    nonce: String,
    pub expired: bool,
}

impl Drop for Parking<'_> {
    fn drop(&mut self) {
        let mut slots = self.table.0.lock().unwrap();
        if slots
            .live
            .get(&self.scope)
            .is_some_and(|slot| slot.nonce == self.nonce)
            && let Some(slot) = slots.live.remove(&self.scope)
        {
            let expired = self.expired;
            let closed = slot.closed(self.scope.clone());
            slots.remember(Closed {
                expired: expired.then_some(slot.ticket),
                ..closed
            });
        }
    }
}

impl Parked {
    pub(super) fn continue_run(&self, call: &Invocation, output: Pipe) -> Continuation {
        let Some(history) = ToolHistory::validate(call) else {
            return Continuation::Rejected;
        };
        let scope = Scope::of(call);
        let mut slots = self.0.lock().unwrap();
        if let Some(slot) = slots.live.get_mut(&scope) {
            let expired = Instant::now() >= slot.due;
            let mut live = false;
            slot.ticket.while_live(|| live = true);
            if !live || slot.resume.is_closed() || !slot.matches(call, &history) {
                return Continuation::Rejected;
            }
            let restart = expired || history.supplement;
            if restart && !ToolHistory::can_rebuild(call) {
                return Continuation::Rejected;
            }
            let Some((results, history)) = slot.results(call, &history) else {
                return Continuation::Rejected;
            };
            let slot = slots
                .live
                .remove(&scope)
                .expect("checked under the same lock");
            slots.remember(slot.closed(scope));
            return if restart {
                // Dropping the sender ends the parked worker. Its ticket
                // remains with the replacement until process and Run finish.
                Continuation::Restart(Some(slot.ticket))
            } else if slot
                .resume
                .send(Resume {
                    output,
                    results,
                    history,
                })
                .is_ok()
            {
                Continuation::Resumed(slot.ticket)
            } else {
                Continuation::Rejected
            };
        }
        if slots
            .live
            .values()
            .any(|slot| overlaps(&slot.ids, &history.ids))
        {
            return Continuation::Rejected;
        }
        let known = slots
            .recent
            .iter_mut()
            .rev()
            .find(|closed| overlaps(&closed.ids, &history.ids));
        if let Some(closed) = known {
            return if closed.scope == scope
                && closed.ids == history.ids
                && closed.history == prefix(call)
                && closed.settings == Settings::of(&call.request)
                && closed.expired.is_some()
                && ToolHistory::can_rebuild(call)
            {
                Continuation::Restart(closed.expired.take())
            } else {
                Continuation::Rejected
            };
        }
        if ToolHistory::can_rebuild(call) {
            Continuation::Restart(None)
        } else {
            Continuation::Rejected
        }
    }

    pub(super) fn insert(&self, scope: Scope, slot: Slot) -> io::Result<Parking<'_>> {
        let mut slots = self.0.lock().unwrap();
        let nonce = slot.nonce.clone();
        match slots.live.entry(scope.clone()) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(slot);
            }
            std::collections::hash_map::Entry::Occupied(_) => {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Ok(Parking {
            table: self,
            scope,
            nonce,
            expired: false,
        })
    }
}

impl Slots {
    fn remember(&mut self, closed: Closed) {
        if self.recent.len() == RECENT_SLOTS {
            self.recent.pop_front();
        }
        self.recent.push_back(closed);
    }
}

impl Slot {
    fn matches(&self, call: &Invocation, history: &ToolHistory<'_>) -> bool {
        self.ids == history.ids
            && self.history == prefix(call)
            && self.settings == Settings::of(&call.request)
            && self
                .proxy
                .upgrade()
                .is_some_and(|proxy| Arc::ptr_eq(&proxy, &call.proxy))
    }

    fn results(
        &mut self,
        call: &Invocation,
        history: &ToolHistory<'_>,
    ) -> Option<(HashMap<String, Value>, History)> {
        let mut results = HashMap::new();
        for part in &history.tail.parts {
            if let Content::Result {
                call_id,
                parts,
                failed,
            } = &part.content
            {
                let content: Vec<Value> = parts
                    .iter()
                    .map(|part| result_part(&part.content))
                    .collect::<Option<_>>()?;
                let value = json!({"content":content, "isError":failed});
                tool_wire::frame(&value).ok()?;
                results.insert(call_id.clone(), value);
            }
        }
        let reply = self.pending.claim(&call.request.turns)?;
        debug_assert_eq!(reply.results.len(), results.len());
        debug_assert_eq!(reply.user.is_empty(), !history.supplement);
        Some((results, self.history.then(history.tail)))
    }

    fn closed(&self, scope: Scope) -> Closed {
        Closed {
            scope,
            ids: self.ids.clone(),
            history: self.history,
            settings: self.settings,
            expired: None,
        }
    }
}

fn prefix(call: &Invocation) -> History {
    History::of(&call.request.turns[..call.request.turns.len() - 1])
}

fn overlaps(known: &[String], incoming: &[&str]) -> bool {
    incoming
        .iter()
        .any(|id| known.iter().any(|known| known == id))
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_tool_round.rs"]
mod tests;

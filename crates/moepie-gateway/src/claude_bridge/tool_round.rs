//! Keep the assistant tool-call reply and its later client result on the
//! same authorized process. The tool child's IDs never identify a caller.
use super::{
    Invocation, Mode,
    native::{Chunk, Fault, Pipe},
    reply::Reply,
    runs::{Cancel, Ticket},
    tool_channel::{Call, ToolChannel},
    tool_wire::{self, MAX_ACTIVE, MAX_CALLS, WAIT},
    turns::PendingTools,
};
use crate::session::SessionKey;
use axum::body::Bytes;
use futures_util::{StreamExt, stream::FuturesUnordered};
use moepie_core::{accounts::AccountKey, logins, proc::Command};
use moepie_protocol::ir::{Content, Request, Role};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::oneshot,
    time::{Instant, timeout, timeout_at},
};

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_tool_round.rs"]
mod tests;

#[derive(Clone, Eq, Hash, PartialEq)]
struct Scope {
    session: SessionKey,
    generation: u64,
    account: AccountKey,
    user: String,
    model: String,
    mode: Mode,
}

impl Scope {
    fn of(call: &Invocation) -> Self {
        Self {
            session: call.session,
            generation: call.generation,
            account: call.account.clone(),
            user: call.user.clone(),
            model: call.model.clone(),
            mode: call.mode,
        }
    }
}

#[derive(Default)]
pub(super) struct Parked(Mutex<HashMap<Scope, Slot>>);

struct Slot {
    nonce: String,
    due: Instant,
    calls: HashMap<String, Offered>,
    pending: PendingTools,
    ticket: Ticket,
    resume: oneshot::Sender<Resume>,
}

struct Offered {
    name: String,
    input: Value,
}

struct Resume {
    output: Pipe,
    results: HashMap<String, Value>,
}

struct Parking<'a> {
    table: &'a Parked,
    scope: Scope,
    nonce: String,
}

impl Drop for Parking<'_> {
    fn drop(&mut self) {
        let mut entries = self.table.0.lock().unwrap();
        if entries
            .get(&self.scope)
            .is_some_and(|slot| slot.nonce == self.nonce)
        {
            entries.remove(&self.scope);
        }
    }
}

impl Parked {
    pub(super) fn continue_run(&self, call: &Invocation, output: Pipe) -> Option<Ticket> {
        let scope = Scope::of(call);
        let mut entries = self.0.lock().unwrap();
        let slot = entries.get_mut(&scope)?;
        if Instant::now() >= slot.due || slot.resume.is_closed() {
            entries.remove(&scope);
            return None;
        }
        let results = slot.results(&call.request)?;
        let slot = entries.remove(&scope)?;
        slot.resume.send(Resume { output, results }).ok()?;
        Some(slot.ticket)
    }

    fn insert(&self, scope: Scope, slot: Slot) -> io::Result<Parking<'_>> {
        let mut entries = self.0.lock().unwrap();
        let nonce = slot.nonce.clone();
        match entries.entry(scope.clone()) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(slot);
            }
            std::collections::hash_map::Entry::Occupied(_) => return Err(invalid()),
        }
        Ok(Parking {
            table: self,
            scope,
            nonce,
        })
    }
}

impl Slot {
    fn results(&mut self, request: &Request) -> Option<HashMap<String, Value>> {
        let (tail, history) = request.turns.split_last()?;
        let last = history.last()?;
        if tail.role != Role::User
            || last.role != Role::Assistant
            || tail.parts.len() != self.calls.len()
        {
            return None;
        }
        let mut declared = HashSet::new();
        for part in &last.parts {
            if let Content::Call {
                id,
                name,
                arguments,
            } = &part.content
            {
                let planned = self.calls.get(id)?;
                let input = serde_json::from_str::<Value>(arguments).ok()?;
                if &planned.name != name || planned.input != input || !declared.insert(id) {
                    return None;
                }
            }
        }
        if declared.len() != self.calls.len() {
            return None;
        }
        let mut results = HashMap::new();
        for part in &tail.parts {
            let Content::Result {
                call_id,
                parts,
                failed,
            } = &part.content
            else {
                return None;
            };
            let content: Vec<Value> = parts
                .iter()
                .map(|part| result_part(&part.content))
                .collect::<Option<_>>()?;
            let value = json!({"content": content, "isError": failed});
            tool_wire::frame(&value).ok()?;
            results.insert(call_id.clone(), value);
        }
        let reply = self.pending.claim(&request.turns)?;
        debug_assert_eq!(reply.results.len(), results.len());
        debug_assert!(reply.user.is_empty());
        Some(results)
    }
}

fn result_part(part: &Content) -> Option<Value> {
    match part {
        Content::Text(text) => Some(json!({"type":"text","text":text})),
        Content::Image { url, .. } => {
            let (mime, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
            if !matches!(
                mime,
                "image/jpeg" | "image/png" | "image/gif" | "image/webp"
            ) {
                return None;
            }
            Some(json!({"type":"image","mimeType":mime,"data":data}))
        }
        _ => None,
    }
}

pub(super) fn continuation(request: &Request) -> bool {
    request.turns.last().is_some_and(|last| {
        last.parts
            .iter()
            .any(|p| matches!(p.content, Content::Result { .. }))
    })
}

pub(super) struct Tools {
    channel: ToolChannel,
    parked: Arc<Parked>,
    seen: HashSet<String>,
}

impl Tools {
    pub(super) async fn open(request: &Request, parked: Arc<Parked>) -> io::Result<Self> {
        Ok(Self {
            channel: ToolChannel::open(request).await?,
            parked,
            seen: HashSet::new(),
        })
    }

    pub(super) fn configure(&self, command: Command, helper: &Path) -> Command {
        self.channel.configure(command, helper)
    }

    pub(super) async fn ready(&mut self) -> io::Result<()> {
        self.channel
            .listed
            .wait_for(|ready| *ready)
            .await
            .map_err(|_| invalid())?;
        Ok(())
    }

    pub(super) async fn close(self) {
        self.channel.close().await;
    }

    pub(super) async fn call(
        &mut self,
        call: &Invocation,
        cancel: &Cancel,
        output: &mut Pipe,
        reply: &mut Reply,
        mut message: Value,
    ) -> Result<(), Fault> {
        let wanted = self.offer(&mut message)?;
        let (calls, mut callbacks, pending) = timeout(
            Duration::from_secs(8),
            self.callbacks(&call.request, wanted),
        )
        .await
        .map_err(|_| Fault::Interrupted)??;
        let (resume, wait) = oneshot::channel();
        let nonce = logins::nonce().map_err(|_| Fault::Interrupted)?;
        let due = Instant::now() + WAIT - Duration::from_secs(10);
        let slot = Slot {
            nonce,
            due,
            calls,
            pending,
            ticket: cancel.ticket(),
            resume,
        };
        let bytes = reply.tool_message(message)?;
        let parking = self.parked.insert(Scope::of(call), slot)?;
        output
            .send(Ok(Chunk::Parked(Bytes::from(bytes))))
            .await
            .map_err(|_| Fault::Interrupted)?;
        let Resume {
            output: next,
            mut results,
        } = {
            let mut closed = callbacks
                .values_mut()
                .map(|sender| sender.closed())
                .collect::<FuturesUnordered<_>>();
            tokio::select! {
                biased;
                _ = closed.next() => return Err(Fault::Interrupted),
                resume = timeout_at(due, wait) => resume.map_err(|_| Fault::Interrupted)?.map_err(|_| Fault::Interrupted)?,
            }
        };
        drop(parking);
        *output = next;
        for (id, deliver) in callbacks {
            let result = results.remove(&id).ok_or(Fault::Interrupted)?;
            deliver.send(result).map_err(|_| Fault::Interrupted)?;
        }
        reply.next_round();
        Ok(())
    }

    fn offer(&mut self, message: &mut Value) -> io::Result<HashMap<String, (String, Offered)>> {
        let content = message["content"].as_array_mut().ok_or_else(invalid)?;
        let mut wanted = HashMap::new();
        for block in content
            .iter_mut()
            .filter(|block| block["type"] == "tool_use")
        {
            let raw = block["id"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 128)
                .ok_or_else(invalid)?
                .to_owned();
            if !self.seen.insert(raw.clone()) || self.seen.len() > MAX_CALLS {
                return Err(invalid());
            }
            let name = self
                .channel
                .name(block["name"].as_str().ok_or_else(invalid)?)
                .ok_or_else(invalid)?
                .to_owned();
            let input = block["input"]
                .as_object()
                .ok_or_else(invalid)?
                .clone()
                .into();
            let public = format!("toolu_{}", logins::nonce().map_err(|_| invalid())?);
            block["id"] = public.clone().into();
            block["name"] = name.clone().into();
            wanted.insert(raw, (public, Offered { name, input }));
        }
        if wanted.is_empty() || wanted.len() > MAX_ACTIVE {
            return Err(invalid());
        }
        Ok(wanted)
    }

    async fn callbacks(
        &mut self,
        request: &Request,
        mut wanted: HashMap<String, (String, Offered)>,
    ) -> io::Result<(
        HashMap<String, Offered>,
        HashMap<String, oneshot::Sender<Value>>,
        PendingTools,
    )> {
        let mut calls = HashMap::new();
        let mut callbacks = HashMap::new();
        let mut pending = PendingTools::default();
        while !wanted.is_empty() {
            let Call {
                id,
                name,
                arguments,
                reply,
            } = self.channel.calls.recv().await.ok_or_else(invalid)?;
            let Some((public, expected)) = wanted.get(&id) else {
                continue;
            };
            if expected.name != name || expected.input != arguments || reply.is_closed() {
                continue;
            }
            pending
                .register(request, public, &name)
                .map_err(|_| invalid())?;
            let (public, expected) = wanted.remove(&id).ok_or_else(invalid)?;
            callbacks.insert(public.clone(), reply);
            calls.insert(public, expected);
        }
        Ok((calls, callbacks, pending))
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid Claude Code tool exchange",
    )
}

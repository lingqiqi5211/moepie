//! Keep the assistant tool-call reply and its later client result on the
//! same authorized process. The tool child's IDs never identify a caller.
use super::{
    Invocation, Proxy,
    early_tools::EarlyTools,
    history::{History, Scope, Settings},
    native::{Chunk, Fault, Pipe},
    reply::Reply,
    runs::{Cancel, Ticket},
    tool_channel::{Call, ToolChannel},
    tool_wire::{self, MAX_ACTIVE, MAX_CALLS, WAIT},
    turns::PendingTools,
};
use axum::body::Bytes;
use futures_util::{StreamExt, stream::FuturesUnordered};
use moepie_core::{logins, proc::Command};
use moepie_protocol::ir::{Content, Request, Role};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::Path,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    sync::oneshot,
    time::{Instant, timeout, timeout_at},
};

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_tool_round.rs"]
mod tests;

#[derive(Default)]
pub(super) struct Parked(Mutex<HashMap<Scope, Slot>>);

struct Slot {
    nonce: String,
    due: Instant,
    ids: Vec<String>,
    history: History,
    settings: Settings,
    proxy: Weak<dyn Proxy>,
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
    history: History,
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
        let (results, history) = slot.results(call)?;
        let slot = entries.remove(&scope)?;
        slot.resume
            .send(Resume {
                output,
                results,
                history,
            })
            .ok()?;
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
    fn results(&mut self, call: &Invocation) -> Option<(HashMap<String, Value>, History)> {
        let request = &call.request;
        let (tail, prefix) = request.turns.split_last()?;
        if !self
            .proxy
            .upgrade()
            .is_some_and(|proxy| Arc::ptr_eq(&proxy, &call.proxy))
            || tail.role != Role::User
            || tail.parts.len() != self.ids.len()
            || call.tool_result_ids != self.ids
            || History::of(prefix) != self.history
            || Settings::of(request) != self.settings
        {
            return None;
        }
        let mut results = HashMap::new();
        for (part, expected) in tail.parts.iter().zip(&self.ids) {
            let Content::Result {
                call_id,
                parts,
                failed,
            } = &part.content
            else {
                return None;
            };
            if call_id != expected {
                return None;
            }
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
        Some((results, self.history.then(tail)))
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
    history: Option<History>,
    queued: Option<(Instant, Call)>,
    early: EarlyTools,
}

impl Tools {
    pub(super) async fn open(request: &Request, parked: Arc<Parked>) -> Result<Self, Fault> {
        use super::tool_channel::OpenError;
        let channel = ToolChannel::open(request)
            .await
            .map_err(|error| match error {
                OpenError::Declarations => Fault::Status(axum::http::StatusCode::BAD_REQUEST),
                OpenError::Channel => Fault::Interrupted,
            })?;
        Ok(Self {
            channel,
            parked,
            seen: HashSet::new(),
            history: None,
            queued: None,
            early: EarlyTools::default(),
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

    pub(super) fn late_transcript(
        &mut self,
        reply: &mut Reply,
        message: &mut Value,
    ) -> io::Result<bool> {
        self.early.reconcile(&self.channel, reply, message)
    }

    pub(super) async fn before_transcript(
        &mut self,
        call: &Invocation,
        cancel: &Cancel,
        output: &mut Pipe,
        reply: &mut Reply,
    ) -> Result<(), Fault> {
        if self.queued.is_none()
            && let Ok(callback) = self.channel.calls.try_recv()
        {
            self.queued = Some((Instant::now() + Duration::from_secs(1), callback));
        }
        let Some((due, callback)) = &self.queued else {
            return Ok(());
        };
        if callback.reply.is_closed() {
            self.queued = None;
            return Ok(());
        }
        if Instant::now() < *due {
            return Ok(());
        }
        let name = self.channel.qualified(&callback.name).ok_or_else(invalid)?;
        let nonce = logins::nonce().map_err(|_| invalid())?;
        let mut message = json!({"id":format!("msg_{nonce}"), "type":"message", "role":"assistant",
        "model":call.model, "stop_reason":"tool_use", "content":[{
            "type":"tool_use", "id":callback.id, "name":name, "input":callback.arguments
        }]});
        self.early.offer(
            callback.id.clone(),
            callback.name.clone(),
            callback.arguments.clone(),
        )?;
        self.early.add_usage(&mut message);
        self.call(call, cancel, (output, reply), message).await
    }

    pub(super) async fn call(
        &mut self,
        call: &Invocation,
        cancel: &Cancel,
        downstream: (&mut Pipe, &mut Reply),
        mut message: Value,
    ) -> Result<(), Fault> {
        let (output, reply) = downstream;
        let wanted = self.offer(&mut message)?;
        let ids = message["content"]
            .as_array()
            .ok_or_else(invalid)?
            .iter()
            .filter(|block| block["type"] == "tool_use")
            .map(|block| block["id"].as_str().map(str::to_owned).ok_or_else(invalid))
            .collect::<io::Result<Vec<_>>>()?;
        let history = self
            .history
            .unwrap_or_else(|| History::of(&call.request.turns))
            .assistant(&message)
            .ok_or_else(invalid)?;
        let (mut callbacks, pending) = timeout(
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
            ids,
            history,
            settings: Settings::of(&call.request),
            proxy: Arc::downgrade(&call.proxy),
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
        self.early.sent();
        let Resume {
            output: next,
            mut results,
            history,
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
        self.history = Some(history);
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
    ) -> io::Result<(HashMap<String, oneshot::Sender<Value>>, PendingTools)> {
        let mut callbacks = HashMap::new();
        let mut pending = PendingTools::default();
        while !wanted.is_empty() {
            let Call {
                id,
                name,
                arguments,
                reply,
            } = match self.queued.take() {
                Some((_, queued)) => queued,
                None => self.channel.calls.recv().await.ok_or_else(invalid)?,
            };
            let Some((public, expected)) = wanted.get(&id) else {
                continue;
            };
            if expected.name != name || expected.input != arguments || reply.is_closed() {
                continue;
            }
            pending
                .register(request, public, &name)
                .map_err(|_| invalid())?;
            let (public, _) = wanted.remove(&id).ok_or_else(invalid)?;
            callbacks.insert(public, reply);
        }
        Ok((callbacks, pending))
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid Claude Code tool exchange",
    )
}

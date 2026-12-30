//! A single short critical section serializes admission, writing a frame's
//! intent, dispatch and cancellation. Only the writer touches the OS pipe.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    collections::VecDeque,
    sync::{Mutex, MutexGuard},
};
use tokio::sync::{Notify, watch};

pub(in crate::plugins) struct Packet {
    pub bytes: Vec<u8>,
    pub charge: Option<Charge>,
}
impl Packet {
    pub(in crate::plugins) fn new(msg: &ToHost) -> Result<Self> {
        let mut bytes = serde_json::to_vec(msg).map_err(|_| Failure::Protocol)?;
        if bytes.len() > MAX_LINE_BYTES {
            return Err(Failure::Protocol.into());
        }
        bytes.push(b'\n');
        Ok(Self {
            bytes,
            charge: None,
        })
    }
}

enum Phase {
    Unary,
    Upload {
        total: usize,
        expected: Option<usize>,
    },
    Head,
    Stream,
    Done,
}
struct Pending {
    tx: mpsc::Sender<Result<Message>>,
    phase: Phase,
    credit: usize,
    consumed: usize,
    charge: Option<Charge>,
}
impl Pending {
    fn accept(&mut self, frame: FromHost) -> Result<Message> {
        match (&mut self.phase, frame) {
            (_, FromHost::Error { code, .. }) => Err(Error::Operation(code)),
            (
                Phase::Unary,
                reply @ (FromHost::Prompt { .. }
                | FromHost::Validated { .. }
                | FromHost::Challenge { .. }
                | FromHost::Prepared { .. }
                | FromHost::Saved { .. }
                | FromHost::Ack { .. }
                | FromHost::Providers { .. }
                | FromHost::Usage { .. }
                | FromHost::Checkin { .. }),
            ) => {
                self.phase = Phase::Done;
                Ok(Message::Reply(Box::new(reply)))
            }
            (Phase::Upload { total, expected }, FromHost::Received { next_offset, .. })
                if *expected == Some(next_offset) =>
            {
                *expected = None;
                if next_offset == *total {
                    self.phase = Phase::Head;
                }
                Ok(Message::Received)
            }
            (
                Phase::Head,
                FromHost::Head {
                    status,
                    mut headers,
                    sign_in,
                    shape_refused,
                    proof,
                    ..
                },
            ) if (200..600).contains(&status) => {
                if headers.len() > 256
                    || headers
                        .iter()
                        .map(|(k, v)| k.len() + v.len() + 4)
                        .sum::<usize>()
                        > FRAME
                {
                    return Err(Failure::Protocol.into());
                }
                headers.retain(|key, _| {
                    let lower = key.to_ascii_lowercase();
                    !lower.starts_with("x-magpie-")
                        && !matches!(
                            lower.as_str(),
                            "content-length"
                                | "content-encoding"
                                | "transfer-encoding"
                                | "connection"
                                | "set-cookie"
                                | "authorization"
                                | "proxy-authorization"
                                | "cookie"
                                | "x-api-key"
                                | "x-goog-api-key"
                        )
                });
                self.phase = Phase::Stream;
                Ok(Message::Head(
                    status,
                    headers,
                    Advice {
                        sign_in,
                        shape_refused: shape_refused && status >= 400,
                    },
                    proof,
                ))
            }
            (Phase::Stream, FromHost::Chunk { data, .. })
                if !data.is_empty() && data.len() <= FRAME.div_ceil(3) * 4 =>
            {
                let bytes = STANDARD.decode(data).map_err(|_| Failure::Protocol)?;
                if bytes.len() > FRAME {
                    return Err(Failure::Protocol.into());
                }
                self.credit = self
                    .credit
                    .checked_sub(bytes.len() + OVERHEAD)
                    .ok_or(Failure::Protocol)?;
                Ok(Message::Chunk(bytes))
            }
            (Phase::Stream, FromHost::End { .. }) => {
                self.phase = Phase::Done;
                Ok(Message::End)
            }
            _ => Err(Failure::Protocol.into()),
        }
    }
}

#[derive(Default)]
struct State {
    last: u32,
    auth: credentials::Book,
    pending: BTreeMap<Id, Pending>,
    // An empty entry reserves wire order while the caller prepares its frame.
    openings: BTreeMap<Id, Option<Packet>>,
    controls: VecDeque<Packet>,
    credits: VecDeque<Id>,
    uploads: VecDeque<(Id, Packet)>,
    turn: usize,
    dead: bool,
}
impl State {
    fn allocate(&mut self) -> Result<Id> {
        if self.dead {
            return Err(Failure::Exit.into());
        }
        self.last = self.last.checked_add(1).ok_or(Failure::Protocol)?;
        let id = Id::new(self.last).ok_or(Failure::Protocol)?;
        self.openings.insert(id, None);
        Ok(id)
    }
    fn discard(&mut self, id: Id, abort: bool) {
        self.auth.discard(id);
        let sent = self.openings.remove(&id).is_none();
        self.uploads.retain(|(key, _)| *key != id);
        self.credits.retain(|key| *key != id);
        let Some(call) = self.pending.get_mut(&id) else {
            return;
        };
        if !self.dead && sent && abort && !matches!(call.phase, Phase::Done) {
            let mut packet = Packet::new(&ToHost::Abort { v: Version::V1, id }).expect("abort");
            packet.charge = call.charge.take();
            self.controls.push_back(packet);
        }
        call.phase = Phase::Done;
        call.charge = None;
    }
    fn next(&mut self) -> Option<Packet> {
        if let Some(packet) = self.controls.pop_front() {
            return Some(packet);
        }
        // Rotate among coalesced credits, ordered calls and one upload per ID.
        for _ in 0..3 {
            self.turn = (self.turn + 1) % 3;
            match self.turn {
                0 => {
                    if let Some(id) = self.credits.pop_front() {
                        let call = self.pending.get_mut(&id).expect("active stream");
                        let n = std::mem::take(&mut call.consumed);
                        call.credit += n;
                        return Some(
                            Packet::new(&ToHost::Credit {
                                v: Version::V1,
                                id,
                                n,
                            })
                            .expect("credit"),
                        );
                    }
                }
                1 => {
                    if let Some((&id, Some(_))) = self.openings.first_key_value() {
                        return self.openings.remove(&id).flatten();
                    }
                }
                _ => {
                    if let Some(i) = self
                        .uploads
                        .iter()
                        .position(|(id, _)| !self.openings.contains_key(id))
                    {
                        return self.uploads.remove(i).map(|(_, packet)| packet);
                    }
                }
            }
        }
        None
    }
}

#[derive(Default)]
pub(in crate::plugins) struct Channel {
    pub(in crate::plugins) relays: relay::Relays,
    pub(in crate::plugins) changes: std::sync::OnceLock<tokio::sync::broadcast::Sender<Change>>,
    pub(in crate::plugins) notices: Mutex<super::sign_in::Notices>,
    state: Mutex<State>,
    ready: Notify,
    pub(super) logins: AtomicBool,
    closing: watch::Sender<bool>,
    pub drained: Notify,
}
impl Channel {
    pub(in crate::plugins) fn new(root: Option<std::path::PathBuf>) -> Self {
        Self {
            state: Mutex::new(State {
                auth: credentials::Book::new(root),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    pub(in crate::plugins) fn initializing(&self, id: Id, index: usize, until: Option<Instant>) {
        self.lock().auth.initializing(id, index, until);
    }

    pub(in crate::plugins) fn initialized(
        &self,
        plugins: &[Outcome],
        prefer: &std::collections::BTreeMap<String, String>,
    ) {
        self.lock().auth.initialized(plugins, prefer);
    }

    pub(in crate::plugins) fn credential(
        self: &Arc<Self>,
        frame: FromHost,
    ) -> std::result::Result<(), Failure> {
        let mut state = self.lock();
        // Keep replies out of the ordinary call window, including during
        // shutdown. Bound unsolicited error replies if the host stops reading.
        if state.dead || state.controls.len() >= MAX_CALLS * 2 {
            return Err(Failure::Protocol);
        }
        let id = match &frame {
            FromHost::ReserveAuth { id, .. } | FromHost::SaveAuth { id, .. } => Some(*id),
            _ => None,
        };
        if id.is_some_and(|id| id.get() > state.last || state.openings.contains_key(&id)) {
            return Err(Failure::Protocol);
        }
        if let Some(reply) = state.auth.dispatch(Arc::downgrade(self), frame)? {
            state
                .controls
                .push_back(Packet::new(&reply).map_err(|_| Failure::Protocol)?);
            self.ready.notify_one();
        }
        Ok(())
    }

    pub(in crate::plugins) fn saved(&self, serial: Id, result: credentials::ResultOfSave) {
        let mut state = self.lock();
        if let Some(reply) = state.auth.complete(serial, result) {
            state
                .controls
                .push_back(Packet::new(&reply).expect("bounded credential receipt"));
            self.ready.notify_one();
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub(in crate::plugins) fn id(&self) -> std::result::Result<Id, Failure> {
        self.lock().allocate().map_err(|_| Failure::Protocol)
    }
    pub(in crate::plugins) fn control(&self, msg: ToHost) -> std::result::Result<(), Failure> {
        let id = match &msg {
            ToHost::Init { id, .. }
            | ToHost::Shutdown { id, .. }
            | ToHost::SetProviderOptions { id, .. }
            | ToHost::Ping { id, .. } => Some(*id),
            _ => None,
        };
        let cancelled = match &msg {
            ToHost::Abort { id, .. } => Some(*id),
            _ => None,
        };
        let packet = Packet::new(&msg).map_err(|_| Failure::Protocol)?;
        let mut state = self.lock();
        if state.dead {
            return Err(Failure::Exit);
        }
        if cancelled.is_some_and(|key| state.openings.remove(&key).is_some()) {
            // A queued options call must never be applied after its timeout.
            self.ready.notify_one();
            return Ok(());
        }
        if let Some(id) = id {
            *state.openings.get_mut(&id).ok_or(Failure::Protocol)? = Some(packet);
        } else {
            state.controls.push_back(packet);
        }
        self.ready.notify_one();
        Ok(())
    }
    pub(in crate::plugins) async fn write(&self) -> Packet {
        loop {
            if let Some(packet) = self.lock().next() {
                return packet;
            }
            self.ready.notified().await;
        }
    }
    pub(super) fn register(&self, tx: mpsc::Sender<Result<Message>>, stream: bool) -> Result<Id> {
        let mut state = self.lock();
        if *self.closing.borrow() {
            return Err(Failure::Stopped.into());
        }
        if state.controls.len() >= MAX_CALLS {
            return Err(Failure::Busy.into());
        }
        let id = state.allocate()?;
        let phase = if stream { Phase::Head } else { Phase::Unary };
        state.pending.insert(
            id,
            Pending {
                tx,
                phase,
                credit: WINDOW,
                consumed: 0,
                charge: None,
            },
        );
        Ok(id)
    }
    pub(super) fn open(
        &self,
        id: Id,
        packet: Packet,
        total: Option<usize>,
        (request, end): (&ToHost, Instant),
    ) -> Result<()> {
        let mut state = self.lock();
        let call = state.pending.get_mut(&id).ok_or(Failure::Stopped)?;
        call.charge = packet.charge.clone();
        if let Some(total) = total {
            call.phase = Phase::Upload {
                total,
                expected: None,
            };
        }
        *state.openings.get_mut(&id).ok_or(Failure::Stopped)? = Some(packet);
        state.auth.begin(id, request, end);
        self.ready.notify_one();
        Ok(())
    }
    pub(super) fn upload(&self, id: Id, packet: Packet, offset: usize) -> Result<()> {
        let mut state = self.lock();
        let call = state.pending.get_mut(&id).ok_or(Failure::Stopped)?;
        let Phase::Upload { expected, .. } = &mut call.phase else {
            return Err(Failure::Stopped.into());
        };
        *expected = Some(offset);
        state.uploads.push_back((id, packet));
        self.ready.notify_one();
        Ok(())
    }
    pub(super) fn consume(&self, id: Id, n: usize) {
        let mut state = self.lock();
        let Some(call) = state.pending.get_mut(&id) else {
            return;
        };
        if !matches!(call.phase, Phase::Stream) {
            return;
        }
        let first = call.consumed == 0;
        call.consumed = call
            .consumed
            .checked_add(n)
            .expect("bounded by outstanding credit");
        assert!(call.consumed <= WINDOW - call.credit);
        if first {
            state.credits.push_back(id);
            self.ready.notify_one();
        }
    }
    pub(super) fn release(&self, id: Id) {
        let mut state = self.lock();
        state.discard(id, true);
        state.pending.remove(&id);
        self.ready.notify_one();
        if state.pending.is_empty() {
            self.drained.notify_one();
        }
    }
    pub(in crate::plugins) fn route(
        &self,
        id: Id,
        frame: FromHost,
    ) -> std::result::Result<(), Failure> {
        let mut state = self.lock();
        if id.get() > state.last {
            return Err(Failure::Protocol);
        }
        let premature = state.openings.contains_key(&id)
            || (!matches!(frame, FromHost::Error { .. })
                && state.uploads.iter().any(|(key, _)| *key == id));
        let State { pending, auth, .. } = &mut *state;
        let Some(call) = pending.get_mut(&id) else {
            return Ok(());
        };
        if matches!(call.phase, Phase::Done) {
            return Ok(());
        }
        let result = if premature {
            Err(Failure::Protocol.into())
        } else {
            auth.reply(id, &frame)?;
            call.accept(frame)
        };
        let abort = matches!(result, Err(Error::Host(_)));
        let done = result.is_err() || matches!(call.phase, Phase::Done);
        // The receiver cannot exceed one head, the charged window and a
        // terminal. Upload has exactly one acknowledgement in flight.
        if matches!(
            call.tx.try_send(result),
            Err(mpsc::error::TrySendError::Full(_))
        ) {
            return Err(Failure::Protocol);
        }
        if done {
            state.discard(id, abort);
            self.ready.notify_one();
        }
        Ok(())
    }
    pub(in crate::plugins) fn retire(&self) {
        let mut state = self.lock();
        let notify = self.logins.load(Ordering::Acquire)
            || !state.pending.is_empty()
            || state.auth.has_recent();
        state.auth.retire();
        if !self.closing.send_replace(true)
            && notify
            && !state.dead
            && let Ok(id) = state.allocate()
        {
            let packet = Packet::new(&ToHost::RetireLogins { v: Version::V1, id }).expect("retire");
            state.openings.insert(id, Some(packet));
            self.ready.notify_one();
        }
    }
    pub(in crate::plugins) fn retired(&self) -> bool {
        *self.closing.borrow()
    }
    pub(super) async fn closed(&self) {
        let _ = self.closing.subscribe().wait_for(|closed| *closed).await;
    }
    pub(in crate::plugins) fn empty(&self) -> bool {
        self.lock().pending.is_empty()
    }
    pub(in crate::plugins) fn finish(&self, reason: Failure) {
        self.retire();
        let mut state = self.lock();
        state.dead = reason != Failure::Stopped;
        for id in state.pending.keys().copied().collect::<Vec<_>>() {
            if let Some(call) = state.pending.get(&id)
                && !matches!(call.phase, Phase::Done)
            {
                let _ = call.tx.try_send(Err(reason.into()));
            }
            state.discard(id, true);
        }
        state.pending.clear();
        if state.dead {
            state.auth.disconnect();
            state.controls.clear();
            state.openings.clear();
        }
        self.ready.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn retire_sends_retire_logins_when_pending_empty_and_recent_present() {
        let dir = tempfile::tempdir().unwrap();
        let channel = Channel::new(Some(dir.path().to_path_buf()));
        let (tx, _rx) = mpsc::channel(4);
        let call_id = channel.register(tx, true).unwrap();
        let req = ToHost::Fetch {
            v: Version::V1,
            id: call_id,
            window: WINDOW,
            params: Box::new(Fetch {
                provider: "demo".into(),
                account: "demo".into(),
                binding: "seat".into(),
                model: "m".into(),
                path: "/".into(),
                method: "GET".into(),
                proxy: "direct".into(),
                ..Default::default()
            }),
            body: None,
            body_bytes: None,
        };
        let packet = Packet::new(&req).unwrap();
        channel
            .open(
                call_id,
                packet,
                None,
                (&req, Instant::now() + Duration::from_secs(5)),
            )
            .unwrap();
        let _opening = channel.write().await;
        channel.release(call_id);
        assert!(channel.empty());
        let abort = channel.write().await;
        assert!(
            std::str::from_utf8(&abort.bytes)
                .unwrap()
                .contains(r#""method":"abort""#)
        );
        channel.retire();
        let next = tokio::time::timeout(Duration::from_secs(1), channel.write())
            .await
            .expect("retire() must enqueue RetireLogins when recent is non-empty");
        assert!(
            std::str::from_utf8(&next.bytes)
                .unwrap()
                .contains(r#""method":"retireLogins""#)
        );
    }
}

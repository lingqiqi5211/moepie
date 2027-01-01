//! Hold one upstream attempt. The caller owns routing, retry policy and accounting.
mod attempt;
mod events;
mod loops;
mod metadata;
mod reader;
pub(crate) use reader::declared_stream;
mod splice;
mod timing;
mod whole;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    body::{Body, Bytes},
    http::HeaderMap,
};
use moepie_core::outage::Vendor;
use moepie_protocol::{Protocol, ir::Usage};
use tokio::{sync::mpsc, time::Instant};

pub enum Held {
    Ready(Passing),
    Failed(Box<Failure>),
}

impl From<Failure> for Held {
    fn from(failure: Failure) -> Self {
        Self::Failed(Box::new(failure))
    }
}

pub struct HoldRules {
    /// Protocol of the reply being held. Splice only like protocols.
    pub protocol: Protocol,
    pub vendor: Vendor,
    pub model: String,
    pub streaming: bool,
    pub last: bool,
    pub hold_thinking: bool,
    pub empty_fails: bool,
    pub whole: bool,
    pub loop_guard: bool,
    /// Set only while another attempt is permitted by the refusal budget.
    pub handover: bool,
    pub splice: Option<Splice>,
    /// Capture at send time so waiting for headers counts towards the deadline.
    pub started: Instant,
    pub first_wait: Option<Duration>,
    /// A downstream protocol codec owns framing of errors after release.
    pub(crate) codec: bool,
    pub(crate) relay_json: bool,
    /// A prefilled stream cannot safely append a whole generated reply.
    pub(crate) continuation: bool,
    pub whole_limit: usize,
}

impl HoldRules {
    pub fn new(protocol: Protocol, started: Instant) -> Self {
        Self {
            protocol,
            started,
            vendor: Vendor::Other,
            model: String::new(),
            streaming: true,
            last: false,
            hold_thinking: true,
            empty_fails: true,
            whole: false,
            loop_guard: true,
            handover: false,
            splice: None,
            first_wait: None,
            codec: false,
            relay_json: false,
            continuation: false,
            whole_limit: moepie_protocol::reply::LIMIT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    Http,
    StreamError,
    Refused,
    Empty,
    Slow,
    Looped,
    Cut,
    Limit,
}

pub struct Failure {
    /// Original HTTP facts for outage::classify. Never forward these headers wholesale.
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
    pub effective_status: u16,
    pub named: Option<u16>,
    pub kind: Failed,
    pub refusal: Option<String>,
    pub usage: Option<Usage>,
    pub tier_served: String,
    pub timing: Timing,
    /// If present, append this to the open stream if no other attempt will answer.
    /// Never start another HTTP response in that case.
    pub stream_error: Option<Bytes>,
}

#[derive(Default, Debug, Clone, Copy)]
pub struct Timing {
    pub first: Option<Duration>,
    pub first_text: Option<Duration>,
    pub elapsed: Duration,
    pub flow: Option<Duration>,
    pub reasoning_start: Option<Duration>,
    pub hidden_reasoning: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    Complete,
    Failed,
    Disconnected,
    HandOver,
}

pub struct Outcome {
    pub usage: Usage,
    pub tier_served: String,
    pub timing: Timing,
    pub ended: Ended,
    pub failure: Option<Failure>,
    /// Feed this to the next hold on the same open stream. Never replay after text.
    pub splice: Option<Splice>,
}

#[derive(Clone)]
pub struct Splice {
    protocol: Protocol,
    offset: u64,
    sequence: u64,
    response_id: String,
    created: u64,
    last_sent: Option<Instant>,
}
impl Splice {
    pub fn protocol(&self) -> Protocol {
        self.protocol
    }
    pub fn offset(&self) -> u64 {
        self.offset
    }
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
}

/// Share across attempts. Drain pending comments before writing the passing body.
#[derive(Default)]
pub struct KeepAlive {
    pub(crate) comments: Comments,
    committed: bool,
    // The initial request time until a handover carries an actual delivery.
    client: Option<Protocol>,
    quiet_since: Option<Instant>,
}
const QUIET_LIMIT: Duration = Duration::from_secs(240);
impl KeepAlive {
    pub(crate) fn start(&mut self, client: Protocol, started: Instant) {
        self.client = Some(client);
        if client == Protocol::Responses {
            self.quiet_since = Some(started);
        }
    }
    pub(crate) fn too_quiet(&self, protocol: Protocol, until: Instant) -> bool {
        protocol == Protocol::Responses
            && self
                .quiet_since
                .is_some_and(|start| until >= start + QUIET_LIMIT)
    }
    pub fn channel() -> (Self, mpsc::Receiver<Bytes>) {
        let (tx, rx) = mpsc::channel(1);
        (
            Self {
                comments: Comments(Some(Arc::new(Mutex::new(Output {
                    sender: tx,
                    opening: None,
                    last: None,
                })))),
                ..Self::default()
            },
            rx,
        )
    }
    fn quiet_deadline(&mut self, rules: &HoldRules) -> Option<Instant> {
        if !rules.streaming
            || rules.whole
            || self.client.unwrap_or(rules.protocol) != Protocol::Responses
        {
            return None;
        }
        if let Some(sent) = rules
            .splice
            .as_ref()
            .filter(|s| s.protocol == rules.protocol)
            .and_then(|s| s.last_sent)
        {
            self.quiet_since = Some(sent);
        }
        Some(*self.quiet_since.get_or_insert(rules.started) + QUIET_LIMIT)
    }
    pub fn committed(&self) -> bool {
        self.committed || self.comments.last().is_some()
    }
    pub fn mark_open(&mut self) {
        self.committed = true;
    }
    /// The route runner may also call this during a queue or send wait.
    pub fn comment(&mut self, protocol: Protocol) {
        self.comments.send(protocol);
    }
}

// Admission, retries and upstream reads share one downstream cadence.
// The lock only covers try_send and the timestamp, never an await.
#[derive(Default, Clone)]
pub(crate) struct Comments(Option<Arc<Mutex<Output>>>);
struct Output {
    sender: mpsc::Sender<Bytes>,
    opening: Option<(tokio::sync::oneshot::Sender<HeaderMap>, HeaderMap)>,
    last: Option<Instant>,
}
impl Comments {
    pub(crate) fn reopen(&self) -> (KeepAlive, mpsc::Receiver<Bytes>) {
        // The response body replaces the opening receiver. Its first comment
        // must still respect the last one sent during selection or admission.
        let (alive, rx) = KeepAlive::channel();
        if let Some(output) = &alive.comments.0 {
            output.lock().unwrap().last = self.last();
        }
        (alive, rx)
    }
    pub(crate) fn opening(&self) -> tokio::sync::oneshot::Receiver<HeaderMap> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if let Some(out) = &self.0 {
            out.lock().unwrap().opening = Some((tx, HeaderMap::new()));
        }
        rx
    }
    pub(crate) fn note(&self, fill: impl FnOnce(&mut HeaderMap)) {
        if let Some(out) = &self.0
            && let Some((_, headers)) = &mut out.lock().unwrap().opening
        {
            headers.clear();
            fill(headers);
        }
    }
    fn last(&self) -> Option<Instant> {
        self.0.as_ref()?.lock().unwrap().last
    }
    fn send(&self, protocol: Protocol) {
        let Some(output) = &self.0 else { return };
        let mut output = output.lock().unwrap();
        if protocol != Protocol::Gemini
            && output.last.is_none_or(|t| t.elapsed() >= reader::HELD)
            && output
                .sender
                .try_send(Bytes::from_static(b": keepalive\n"))
                .is_ok()
        {
            if let Some((tx, headers)) = output.opening.take() {
                let _ = tx.send(headers);
            }
            output.last = Some(Instant::now());
        }
    }
    pub(crate) async fn wait<F: Future>(
        &self,
        client: Protocol,
        started: Instant,
        upstream: bool,
        future: F,
    ) -> F::Output {
        if self.0.is_none() || client == Protocol::Gemini {
            return future.await;
        }
        let until = upstream.then(|| Instant::now() + reader::IDLE);
        let mut work = std::pin::pin!(future);
        let mut next = self
            .last()
            .map_or(started + reader::FIRST_COMMENT, |sent| sent + reader::HELD);
        loop {
            tokio::select! {
                biased;
                result = &mut work => return result,
                _ = tokio::time::sleep_until(next) => {
                    if until.is_some_and(|end| Instant::now() >= end) {return work.await;}
                    self.send(client);
                    next = Instant::now() + reader::HELD;
                }
            }
        }
    }
}

pub struct Passing {
    pub status: u16,
    pub headers: HeaderMap,
    pub streaming: bool,
    deliver: Box<dyn FnOnce(Done) -> Body + Send>,
}
type Done = Box<dyn FnOnce(Outcome) + Send>;
impl Passing {
    /// Install the callback before returning the body, including for an unpolled drop.
    pub fn into_body(self, done: impl FnOnce(Outcome) + Send + 'static) -> Body {
        (self.deliver)(Box::new(done))
    }
}

/// Read only until a decision is possible. Dropping this future cancels the read.
pub async fn hold(reply: reqwest::Response, rules: HoldRules, alive: &mut KeepAlive) -> Held {
    attempt::start(reply, rules, alive).await
}

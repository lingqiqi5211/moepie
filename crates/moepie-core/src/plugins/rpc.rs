//! Calls on a pinned generation. A stream keeps both permits until the consumer
//! has seen the terminal frame or has dropped the body, even after a reload.
mod dispatch;
mod facts;
pub use facts::{Account, CheckinBinding, Method, Model, Provider, Switch, model_protocol};
pub mod login;
mod readings;
mod relay;
pub use readings::{
    Card, LegacyFailure, LegacyOutcome, LegacyReward, Outcome as CheckinOutcome, Reading, Resets,
    Reward, Target, Window,
};
pub use relay::Bridge;
mod sign_in;
pub use sign_in::AuthVersion;
pub use sign_in::{MovedLapse, SignInNotice, SignInProof};
mod upload;

use super::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    time::{Instant, timeout_at},
};

pub(super) use dispatch::Channel;
pub const WINDOW: usize = 512 << 10;
pub const MAX_STREAMS: usize = 128;
pub const MAX_CALLS: usize = MAX_STREAMS + 64;
pub const FRAME: usize = 64 << 10;
pub const OVERHEAD: usize = 2048;
const WINDOW_WAIT: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Sdk {
    npm: String,
    api_id: String,
    url: String,
    base: String,
}

impl Fetch {
    /// Resolve this from the selected catalog generation, never from client headers.
    pub fn with_model(mut self, model: &Model) -> Self {
        self.model.clone_from(&model.id);
        self.sdk = Some(Sdk {
            npm: model.npm.clone(),
            api_id: model.native_id().to_owned(),
            url: model.url.clone(),
            base: moepie_protocol::vendor::plugin_sdk_base(&model.npm)
                .unwrap_or_default()
                .into(),
        });
        self
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fetch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk: Option<Sdk>,
    pub provider: String,
    pub account: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub binding: String,
    pub model: String,
    pub path: String,
    pub method: String,
    pub headers: BTreeMap<String, String>,
    pub session: String,
    pub proxy: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global: Option<ProxyPolicy>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Host(#[from] Failure),
    #[error("plugin operation failed: {0:?}")]
    Operation(ErrorCode),
    #[error("plugin upload memory is full")]
    Full,
}

type Result<T> = std::result::Result<T, Error>;
pub type Charge = Arc<dyn Send + Sync>;
/// Raw provider -> exact account slot (empty for the provider default) -> route.
pub type Proxies = BTreeMap<String, BTreeMap<String, String>>;

/// Trusted stdio only. URLs can carry proxy credentials and are never logged.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyPolicy {
    pub http: String,
    pub https: String,
    pub bypass: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub system: bool,
    #[serde(
        rename = "httpSocks",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub http_socks: bool,
    #[serde(
        rename = "httpsSocks",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub https_socks: bool,
}

pub type ProxyFuture = std::pin::Pin<Box<dyn std::future::Future<Output = ProxyPolicy> + Send>>;
pub type ProxySource = Arc<dyn Fn() -> ProxyFuture + Send + Sync>;

#[derive(Default)]
pub(super) struct ListingRoutes {
    pub proxies: Proxies,
    pub bindings: Option<Proxies>,
    pub global: Option<ProxyPolicy>,
    pub inventory: bool,
}

pub(super) struct Capacity {
    calls: Arc<Semaphore>,
    streams: Arc<Semaphore>,
    pub(super) running: AtomicBool,
    last_fetch: Mutex<Option<Instant>>,
}
impl Default for Capacity {
    fn default() -> Self {
        Self {
            calls: Arc::new(Semaphore::new(MAX_CALLS)),
            streams: Arc::new(Semaphore::new(MAX_STREAMS)),
            running: AtomicBool::default(),
            last_fetch: Mutex::default(),
        }
    }
}
impl Capacity {
    fn fetched(&self) {
        *self.last_fetch.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
    pub(super) fn quiet_in(&self) -> Duration {
        let hour = Duration::from_secs(3600);
        if self.streams.available_permits() < MAX_STREAMS {
            return hour;
        }
        if !self.running.load(Ordering::Acquire) {
            return Duration::ZERO;
        }
        self.last_fetch
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map_or(Duration::ZERO, |at| hour.saturating_sub(at.elapsed()))
    }
    pub(super) fn active(&self) -> (usize, usize) {
        (
            MAX_CALLS - self.calls.available_permits(),
            MAX_STREAMS - self.streams.available_permits(),
        )
    }
}

enum Message {
    Reply(Box<FromHost>),
    Received,
    Head(u16, BTreeMap<String, String>, Advice, Option<SignInProof>),
    Chunk(Vec<u8>),
    End,
}
struct Ticket {
    id: Id,
    channel: Arc<Channel>,
    rx: mpsc::Receiver<Result<Message>>,
    _call: OwnedSemaphorePermit,
    stream: Option<(OwnedSemaphorePermit, Arc<Capacity>)>,
}
impl Drop for Ticket {
    fn drop(&mut self) {
        if let Some((_, capacity)) = &self.stream {
            capacity.fetched();
        }
        self.channel.release(self.id);
    }
}
impl Ticket {
    async fn receive(&mut self) -> Result<Message> {
        self.rx.recv().await.ok_or(Failure::Exit)?
    }
}

/// Plugin-only hints are consumed separately from forwarded headers. Use the
/// gateway's existing response bytes without polling, buffering or replaying.
#[derive(Clone, Copy, Default)]
pub struct Advice {
    pub sign_in: Option<SignIn>,
    pub shape_refused: bool,
}
impl Advice {
    pub fn outcome(self, status: u16, prefix: &[u8]) -> Option<SignIn> {
        self.sign_in.or_else(|| match status {
            401 if crate::outage::plugin_model_only_401(status, prefix) => Some(SignIn::Kept),
            401 => Some(SignIn::Expired),
            200..=299 => Some(SignIn::Renewed),
            _ => None,
        })
    }
}

pub struct Response {
    pub advice: Advice,
    pub proof: Option<SignInProof>,
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Body,
}

pub struct Body {
    snapshot: Arc<Snapshot>,
    ticket: Option<Ticket>,
    chunk: Vec<u8>,
    offset: usize,
}
impl Body {
    /// An empty destination never polls the channel or returns credit.
    pub async fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        let Some(ticket) = &mut self.ticket else {
            return Ok(0);
        };
        if out.is_empty() {
            return Ok(0);
        }
        if self.offset == self.chunk.len() {
            match ticket.receive().await {
                Ok(Message::Chunk(chunk)) => {
                    self.chunk = chunk;
                    self.offset = 0;
                }
                result => {
                    self.ticket = None;
                    return match result? {
                        Message::End => {
                            self.snapshot.record_call_success();
                            Ok(0)
                        }
                        _ => Err(Failure::Protocol.into()),
                    };
                }
            }
        }
        let n = (self.chunk.len() - self.offset).min(out.len());
        out[..n].copy_from_slice(&self.chunk[self.offset..self.offset + n]);
        self.offset += n;
        let cost = if self.offset == self.chunk.len() {
            self.chunk = Vec::new();
            self.offset = 0;
            n + OVERHEAD
        } else {
            n
        };
        ticket.channel.consume(ticket.id, cost);
        Ok(n)
    }
}

#[derive(Clone)]
pub struct Change {
    pub provider: String,
    pub account: String,
    pub binding: String,
    pub said: Option<SignIn>,
}

impl Snapshot {
    /// A lagged receiver must rebuild its directory. No credentials are sent.
    pub fn changes(&self) -> Result<tokio::sync::broadcast::Receiver<Change>> {
        let (channel, _) = self.rpc.as_ref().ok_or(Failure::Stopped)?;
        Ok(channel
            .changes
            .get_or_init(|| tokio::sync::broadcast::channel(MAX_CALLS).0)
            .subscribe())
    }

    async fn ticket(&self, stream: bool, end: Instant) -> Result<Ticket> {
        let (channel, capacity) = self.rpc.as_ref().ok_or(Failure::Stopped)?;
        if Instant::now() >= end {
            return Err(Failure::Timeout.into());
        }
        let window = if stream {
            let until = end.min(Instant::now() + WINDOW_WAIT);
            let permit = tokio::select! {
                biased;
                _ = channel.closed() => return Err(Failure::Stopped.into()),
                result = timeout_at(until, capacity.streams.clone().acquire_owned()) => {
                    result.map_err(|_| Failure::Timeout)?.map_err(|_| Failure::Stopped)?
                }
            };
            Some(permit)
        } else {
            None
        };
        let permit = capacity
            .calls
            .clone()
            .try_acquire_owned()
            .map_err(|_| Failure::Busy)?;
        // The last upload ACK, head and terminal may coexist with a full
        // window of minimum-cost chunks. No reader ever waits for capacity.
        let (tx, rx) = mpsc::channel(WINDOW / OVERHEAD + 3);
        let id = channel.register(tx, stream)?;
        Ok(Ticket {
            id,
            channel: channel.clone(),
            rx,
            _call: permit,
            stream: window.map(|permit| {
                capacity.fetched();
                (permit, capacity.clone())
            }),
        })
    }

    async fn ask<T>(
        &self,
        end: Instant,
        request: impl FnOnce(Version, Id) -> ToHost,
        decode: impl FnOnce(FromHost) -> Option<T>,
    ) -> Result<T> {
        let mut ticket = self.ticket(false, end).await?;
        let mut msg = request(Version::V1, ticket.id);
        ticket.channel.relays.prepare(&mut msg);
        let packet = dispatch::Packet::new(&msg)?;
        ticket.channel.open(ticket.id, packet, None, (&msg, end))?;
        drop(msg);
        let Message::Reply(frame) = timeout_at(end, ticket.receive())
            .await
            .map_err(|_| Failure::Timeout)??
        else {
            return Err(Failure::Protocol.into());
        };
        let result = decode(*frame).ok_or(Failure::Protocol)?;
        self.record_call_success();
        Ok(result)
    }

    pub async fn providers(&self, end: Instant) -> Result<Vec<Provider>> {
        self.providers_via(Proxies::new(), end).await
    }

    pub async fn providers_via(&self, proxies: Proxies, end: Instant) -> Result<Vec<Provider>> {
        self.list(
            ListingRoutes {
                proxies,
                ..Default::default()
            },
            end,
        )
        .await
    }

    pub(super) async fn list(&self, routes: ListingRoutes, end: Instant) -> Result<Vec<Provider>> {
        self.ask(
            end,
            |v, id| ToHost::Providers {
                v,
                id,
                proxies: routes.proxies,
                bindings: routes.bindings,
                global: routes.global,
                inventory: routes.inventory,
            },
            |reply| match reply {
                FromHost::Providers { providers, .. } => Some(providers),
                _ => None,
            },
        )
        .await
    }

    pub async fn fetch(
        self: &Arc<Self>,
        params: Fetch,
        body: &[u8],
        reserve: impl Fn(usize) -> Option<Charge>,
        end: Instant,
    ) -> Result<Response> {
        let mut ticket = self.ticket(true, end).await?;
        let head = timeout_at(end, async {
            ticket.upload(params, body, reserve, end).await?;
            ticket.receive().await
        })
        .await
        .map_err(|_| Failure::Timeout)??;
        let Message::Head(status, headers, advice, proof) = head else {
            return Err(Failure::Protocol.into());
        };
        Ok(Response {
            advice,
            proof,
            status,
            headers,
            body: Body {
                snapshot: self.clone(),
                ticket: Some(ticket),
                chunk: Vec::new(),
                offset: 0,
            },
        })
    }
}

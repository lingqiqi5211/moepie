//! Stage 7 transport for prepared Codex account turns.
pub(crate) mod backend;
pub(crate) mod catalog;
pub mod compact;
pub(crate) mod dispatch;
mod frames;
pub mod host;
pub(crate) mod images;
pub mod limits;
mod listing;
mod model_cache;
pub mod models;
mod pool;
pub mod reset;
pub mod routes;
pub mod seals;
mod socket;
pub(crate) mod stage;
pub mod upstream;

use moepie_core::catalog::Outbound;
use reqwest::{Request, Response, Url};
use std::sync::Arc;

/// `endpoint` is the configured Codex responses URL. `request` is also
/// the exact HTTP fallback, including any already compressed body.
pub struct Turn<'a> {
    pub request: Request,
    pub endpoint: &'a Url,
    pub account: &'a str,
    pub gateway_key: &'a str,
    pub proxy: Option<&'a str>,
    pub translated: bool,
    pub plain_zstd: Option<&'a [u8]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Shutdown,
    Policy,
    Network,
    Timeout,
    Handshake(u16),
    Protocol,
    Cut,
    TooBig,
    ConnectionLimit,
    Ineligible,
    Bypass,
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Codex transport {self:?}")
    }
}
impl std::error::Error for Failure {}

#[derive(Debug, PartialEq, Eq)]
pub enum Sent {
    Socket { bytes: usize },
    Http(Failure),
}
pub struct Reply {
    pub response: Response,
    pub sent: Sent,
}

pub(super) type Policy<'a> = (&'a dyn Outbound, &'a str);

/// One per listener. Tokio's monotonic clock drives all deadlines. Account
/// wall time is supplied separately to `limits::observe`.
pub struct Transport {
    outbound: Arc<dyn Outbound>,
    pool: Arc<pool::Pool>,
    models: Arc<model_cache::Cache>,
}
impl Transport {
    pub fn new(outbound: Arc<dyn Outbound>) -> Self {
        Self {
            outbound,
            pool: Arc::default(),
            models: Arc::default(),
        }
    }
    pub fn idle(&self) -> usize {
        self.pool.len()
    }
    pub async fn shutdown(&self) {
        self.pool.stop.send_replace(true);
        self.pool.stop.closed().await;
    }
    /// Dropping this future cancels a handshake or a pending first reply.
    /// The HTTP callback uses the caller's normal redirect and deadline policy.
    pub async fn send<F>(
        &self,
        turn: Turn<'_>,
        http: impl FnOnce(Request) -> F,
    ) -> Result<Reply, Failure>
    where
        F: Future<Output = Result<Response, Failure>>,
    {
        self.send_via(turn, None, http).await
    }
    pub(super) async fn send_via<F, E: From<Failure>>(
        &self,
        turn: Turn<'_>,
        policy: Option<Policy<'_>>,
        http: impl FnOnce(Request) -> F,
    ) -> Result<Reply, E>
    where
        F: Future<Output = Result<Response, E>>,
    {
        let policy = policy.unwrap_or((self.outbound.as_ref(), ""));
        let mut stop = self.pool.stop.subscribe();
        tokio::select! {
            biased;
            _=stop.wait_for(|&v|v)=>Err(Failure::Shutdown.into()),
            result=async {
                match self.attempt(&turn,policy).await {
                    Ok(reply)=>Ok(reply),
                    Err(Failure::Policy)=>Err(Failure::Policy.into()),
                    Err(reason)=>Ok(Reply{response:http(turn.request).await?,sent:Sent::Http(reason)}),
                }
            }=>result,
        }
    }
}
impl Drop for Transport {
    fn drop(&mut self) {
        self.pool.stop.send_replace(true);
    }
}

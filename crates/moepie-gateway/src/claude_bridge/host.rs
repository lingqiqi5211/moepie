use crate::{
    send::{Dispatch, SendError},
    session::SessionKey,
};
use axum::body::Bytes;
use futures_util::future::BoxFuture;
use moepie_core::{
    accounts::{AccountKey, claude::Run},
    logins,
    proc::Command,
};
use moepie_protocol::{Protocol, ir, request};
use std::sync::Arc;
use tokio::time::Instant;

/// Created with the provider and network policy of one routing generation.
/// Only a verified D1 lease can supply the account's workspace.
pub trait Proxy: Send + Sync {
    fn resolve<'a>(
        &'a self,
        run: &'a Run,
    ) -> BoxFuture<'a, Result<Box<dyn ChildProxy>, logins::Error>>;
}

pub trait ChildProxy: Send + Sync {
    fn apply(&self, command: Command) -> Command;
    fn close(self: Box<Self>) -> BoxFuture<'static, ()>;
}

/// Model-request mode from the pinned gateway settings.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Mode {
    Interactive,
    Print,
}

impl Mode {
    pub(crate) fn configured(print: bool) -> Self {
        if print {
            Self::Print
        } else {
            Self::Interactive
        }
    }
}

/// A request from the normal admitted attempt loop. The host keeps its
/// cleanup worker alive when either the header wait or the body is dropped.
pub struct Invocation {
    pub mode: Mode,
    pub account: AccountKey,
    pub user: String,
    pub model: String,
    pub session: SessionKey,
    #[doc(hidden)]
    pub generation: u64,
    #[doc(hidden)]
    pub runs_most: i64,
    pub proxy: Arc<dyn Proxy>,
    pub request: ir::Request,
    #[doc(hidden)]
    pub tool_result_ids: Vec<String>,
    pub stream: bool,
    pub deadline: Instant,
}

#[derive(Debug)]
pub enum StartError {
    Unavailable,
    Full,
    /// A fixed diagnostic for the selected interactive mode.
    InteractiveUnavailable(&'static str),
    Proxy,
    Transport,
}

pub trait Host: Send + Sync {
    fn available(&self) -> bool;
    /// Return an ordinary Messages response for the existing hold, delivery
    /// and accounting pipeline. The response body owns the client ticket.
    fn start(&self, invocation: Invocation)
    -> BoxFuture<'_, Result<reqwest::Response, StartError>>;
    fn shutdown(&self) -> BoxFuture<'_, ()>;
}

pub(crate) struct Attempt {
    pub host: Arc<dyn Host>,
    pub mode: Mode,
    pub account: AccountKey,
    pub user: String,
    pub model: String,
    pub session: SessionKey,
    pub generation: u64,
    pub runs_most: i64,
    pub proxy: Arc<dyn Proxy>,
    pub tool_result_ids: Vec<String>,
    pub stream: bool,
}

pub fn endpoint() -> reqwest::Url {
    moepie_protocol::vendor::CLAUDE_MESSAGES
        .parse()
        .expect("Claude Messages endpoint")
}

impl Attempt {
    pub(crate) async fn send(
        &self,
        dispatch: &Dispatch<'_>,
        body: Bytes,
    ) -> Result<reqwest::Response, SendError> {
        if dispatch.peer.is_some() || !self.host.available() {
            return Err(SendError::Blocked);
        }
        let request =
            request::parse(Protocol::Messages, &body).map_err(|_| SendError::Transport)?;
        if let Some((permit, provider, key)) = dispatch.permit {
            permit
                .charge(provider, key)
                .await
                .map_err(|_| SendError::Transport)?;
        }
        tokio::time::timeout_at(
            dispatch.deadline,
            self.host.start(Invocation {
                mode: self.mode,
                account: self.account.clone(),
                user: self.user.clone(),
                model: self.model.clone(),
                session: self.session,
                generation: self.generation,
                runs_most: self.runs_most,
                proxy: self.proxy.clone(),
                request,
                tool_result_ids: self.tool_result_ids.clone(),
                stream: self.stream,
                deadline: dispatch.deadline,
            }),
        )
        .await
        .map_err(|_| SendError::Timeout)?
        .map_err(|error| match error {
            StartError::Unavailable => SendError::Blocked,
            StartError::Full => SendError::ClaudeFull,
            StartError::InteractiveUnavailable(why) => SendError::ClaudeInteractiveUnavailable(why),
            StartError::Proxy => SendError::Proxy,
            StartError::Transport => SendError::Transport,
        })
    }
}

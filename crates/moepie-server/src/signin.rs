//! Trusted sign-in hosts. No management routes are mounted here.
#[doc(hidden)]
pub mod antigravity;
mod callback;
#[doc(hidden)]
pub mod child_proxy;
#[doc(hidden)]
pub mod claude;
pub mod codex;
pub mod copilot;
mod flows;
pub mod gemini;
mod renew;
use crate::live::Runtime;
use crate::outbound::Clients;
pub use callback::Loopback;
pub use flows::{Activation, Adapter, Challenge, Grant, Method, Poll, Scope, SignIns};
use moepie_core::logins::{Error, proxy::Route};
pub use renew::{Credential, Material, Refresh, Renewals, Rotation};
use std::collections::HashMap;
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::time::timeout;

/// Only explicitly selected local providers are registered. CLI and server
/// use the same registrations. Isolated runtimes start with none.
#[derive(Default)]
pub struct Registry {
    adapters: HashMap<String, Arc<dyn Adapter>>,
    refresh: HashMap<String, Arc<dyn Refresh>>,
}
impl Registry {
    pub fn builtins(rt: &Runtime) -> Self {
        let mut registry = Self::default();
        codex::register(&mut registry, rt);
        claude::register(&mut registry, rt);
        copilot::register(&mut registry, rt);
        antigravity::register(&mut registry, rt);
        gemini::register(&mut registry, rt);
        registry
    }
    pub fn register(
        &mut self,
        id: &str,
        adapter: Arc<dyn Adapter>,
        refresh: Option<Arc<dyn Refresh>>,
    ) {
        self.adapters.insert(id.into(), adapter);
        if let Some(adapter) = refresh {
            self.refresh.insert(id.into(), adapter);
        } else {
            self.refresh.remove(id);
        }
    }
    #[doc(hidden)]
    pub fn hosts(self, rt: Arc<Runtime>) -> Hosts {
        Hosts {
            sign_ins: SignIns::new(rt.clone(), self.adapters),
            renewals: Renewals::new(rt, self.refresh),
        }
    }
    pub fn sign_ins(self, rt: Arc<Runtime>) -> SignIns {
        SignIns::new(rt, self.adapters)
    }
}
pub struct Hosts {
    pub sign_ins: SignIns,
    pub renewals: Arc<Renewals>,
}
impl Hosts {
    pub(crate) fn new(runtime: Arc<Runtime>) -> Self {
        Registry::builtins(&runtime).hosts(runtime)
    }
    pub(crate) async fn shutdown(&self) {
        tokio::join!(self.sign_ins.shutdown(), self.renewals.shutdown());
    }
}

pub type Operation<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
async fn blocking<T: Send + 'static>(
    op: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(op)
        .await
        .map_err(|_| Error::Unavailable)?
}

/// All login requests (including polling, identity and refresh) use the same
/// choice. The non-following client has no provider TLS exemptions. Bound
/// resolution, headers and body together and discard vendor error text.
#[derive(Clone)]
pub struct Network {
    clients: Arc<Clients>,
    choice: Option<String>,
    // Only set during begin. A child that outlives that future keeps a
    // receiver until its private files and credentials have been cleared.
    launch: Option<tokio::sync::watch::Receiver<bool>>,
}
impl Network {
    pub(crate) fn new(clients: Arc<Clients>, route: &Route) -> Self {
        Self {
            clients,
            choice: route.choice().map(str::to_owned),
            launch: None,
        }
    }
    pub async fn send(&self, request: reqwest::Request) -> Result<(u16, Vec<u8>), Error> {
        self.send_bounded(request, 1 << 20).await
    }

    pub(crate) async fn send_bounded(
        &self,
        request: reqwest::Request,
        limit: usize,
    ) -> Result<(u16, Vec<u8>), Error> {
        timeout(Duration::from_secs(30), async {
            let client = self
                .clients
                .for_target(request.url(), self.choice.as_deref())
                .await
                .map_err(|_| Error::Proxy)?;
            let mut response = client.execute(request).await.map_err(|_| Error::Network)?;
            let status = response.status();
            if status.is_redirection() {
                return Err(Error::Network);
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| Error::Network)? {
                if body.len() + chunk.len() > limit {
                    return Err(Error::Network);
                }
                body.extend_from_slice(&chunk);
            }
            Ok((status.as_u16(), body))
        })
        .await
        .map_err(|_| Error::Timeout)?
    }
}

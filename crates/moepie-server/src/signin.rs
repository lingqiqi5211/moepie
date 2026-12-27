//! Trusted sign-in hosts. No management routes are mounted here.
mod callback;
#[doc(hidden)]
pub mod child_proxy;
#[doc(hidden)]
pub mod claude;
mod flows;
mod renew;
use crate::outbound::Clients;
pub use callback::Loopback;
pub use flows::{Adapter, Challenge, Grant, Method, Poll, Scope, SignIns};
use moepie_core::logins::{Error, proxy::Route};
pub use renew::{Credential, Refresh, Renewals, Rotation};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::time::timeout;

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
pub struct Network {
    clients: Arc<Clients>,
    choice: Option<String>,
}
impl Network {
    fn new(clients: Arc<Clients>, route: &Route) -> Self {
        Self {
            clients,
            choice: route.choice().map(str::to_owned),
        }
    }
    pub async fn send(&self, request: reqwest::Request) -> Result<(u16, Vec<u8>), Error> {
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
                if body.len() + chunk.len() > 1024 * 1024 {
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

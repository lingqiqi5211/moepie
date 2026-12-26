//! Local addresses are an exception to a restrictive list. WSL proof and
//! auxiliary listeners use the same observation, including on a failed read.
use crate::{
    listen::interfaces::{self, Worker},
    wsl::Look,
};
use moepie_gateway::guard::{
    Guard, OwnLookup,
    allow::{Interfaces, Wsl, WslKey},
};
use std::{io, net::IpAddr, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    sync::{Mutex, watch},
    time::{Instant, timeout},
};

pub(super) fn local() -> OwnLookup {
    lookup(|| interfaces::read().map(|all| interfaces::own(&all)))
}

// Dropping the request during inspect is a failed read for cache purposes.
// Record the interval from cancellation, before releasing the shared mutex.
struct Refresh<'a> {
    cache: &'a mut Interfaces,
    result: Option<io::Result<Vec<IpAddr>>>,
}
impl Drop for Refresh<'_> {
    fn drop(&mut self) {
        let result = self.result.take();
        self.cache.refresh(Instant::now(), || {
            result.unwrap_or_else(|| Err(io::ErrorKind::Interrupted.into()))
        });
    }
}

pub(super) fn lookup(
    read: impl Fn() -> io::Result<Vec<IpAddr>> + Send + Sync + 'static,
) -> OwnLookup {
    let state = Arc::new(Mutex::new((
        Interfaces::default(),
        Worker::new(Arc::new(read)),
    )));
    Arc::new(move |ip| {
        let state = state.clone();
        Box::pin(async move {
            let mut guard = state.lock().await;
            let (cache, worker) = &mut *guard;
            if cache.due(Instant::now()) {
                let mut refresh = Refresh {
                    cache,
                    result: None,
                };
                refresh.result = Some(
                    timeout(Duration::from_secs(1), worker.inspect())
                        .await
                        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into())),
                );
            }
            cache.contains(ip)
        })
    })
}

/// Beside invokes this off the async runtime, once per ten-second scan or
/// listener change. Publish before binding so the first guest can prove origin.
pub(super) fn observe(
    look: Look,
    dir: PathBuf,
    publish: std::sync::Weak<watch::Sender<Guard>>,
) -> Look {
    Arc::new(move || {
        let Some(key) = WslKey::load(&dir).ok().flatten() else {
            // Revoke before entering a potentially stalled system call.
            if let Some(publish) = publish.upgrade() {
                publish.send_modify(|guard| Arc::make_mut(&mut guard.policy).wsl = None);
            }
            return look();
        };
        let seen = look();
        if let Some(publish) = publish.upgrade() {
            let next = seen.as_ref().ok().map(|seen| {
                let networks: Vec<_> = seen.networks.iter().map(ToString::to_string).collect();
                let prefixes: Vec<_> = networks.iter().map(String::as_str).collect();
                Wsl::new(key.clone(), &prefixes, seen.vias.clone())
            });
            publish.send_modify(|guard| {
                let wsl = &mut Arc::make_mut(&mut guard.policy).wsl;
                if let Some(next) = next {
                    *wsl = Some(next);
                } else if let Some(previous) = wsl {
                    previous.rekey(key);
                }
            });
        }
        seen
    })
}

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
            let mut guard = state.clone().lock_owned().await;
            if !guard.0.due(Instant::now()) {
                return guard.0.contains(ip);
            }
            // Transfer the lock before waiting. Even if every caller goes away,
            // this single refresh publishes its result and starts the cache TTL.
            tokio::spawn(async move {
                let (cache, worker) = &mut *guard;
                let result = timeout(Duration::from_secs(1), worker.inspect_fresh())
                    .await
                    .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
                cache.refresh(Instant::now(), || result);
            });
            state.lock().await.0.contains(ip)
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
        if let Some(publish) = publish.upgrade() {
            // Requests borrow the current policy directly. Rotate immediately,
            // but keep the watch notification as the end-of-scan signal.
            publish.send_if_modified(|guard| {
                if let Some(previous) = &mut Arc::make_mut(&mut guard.policy).wsl {
                    previous.rekey(key.clone());
                }
                false
            });
        }
        let seen = look();
        if let Some(publish) = publish.upgrade() {
            let next = seen.as_ref().ok().map(|seen| {
                let networks: Vec<_> = seen.networks.iter().map(ToString::to_string).collect();
                let prefixes: Vec<_> = networks.iter().map(String::as_str).collect();
                Wsl::new(key, &prefixes, seen.vias.clone())
            });
            publish.send_modify(|guard| {
                if let Some(next) = next {
                    Arc::make_mut(&mut guard.policy).wsl = Some(next);
                }
            });
        }
        seen
    })
}

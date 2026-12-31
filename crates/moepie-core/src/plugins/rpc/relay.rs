//! Translate only the owned outbound RPC. The original choice is still used for
//! configuration, login revision checks, inventory bindings and publication.
use super::{MAX_CALLS, ToHost};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};
use tokio::task::JoinHandle;
use url::Url;

/// Provided by the serving process. Each address includes a private local token.
pub type Bridge = fn(Url) -> Option<(String, JoinHandle<()>)>;

#[derive(Default)]
pub(in crate::plugins) struct Relays {
    pub open: OnceLock<Bridge>,
    routes: Mutex<Routes>,
}

#[derive(Default)]
struct Routes {
    live: HashMap<Url, (String, JoinHandle<()>)>,
    closed: bool,
}

impl Relays {
    fn lock(&self) -> std::sync::MutexGuard<'_, Routes> {
        self.routes.lock().unwrap_or_else(|e| e.into_inner())
    }

    // A callback can arrive well after authorize returned. Keep stable mappings
    // through the last renewal, but never past the lifetime of this Bun pipe.
    pub fn stop(&self) -> Vec<JoinHandle<()>> {
        let mut routes = self.lock();
        routes.closed = true;
        routes
            .live
            .drain()
            .map(|(_, (_, worker))| {
                worker.abort();
                worker
            })
            .collect()
    }

    fn address(&self, proxy: Url) -> Option<String> {
        let open = self.open.get()?;
        {
            let routes = self.lock();
            if let Some((local, _)) = routes.live.get(&proxy) {
                return Some(local.clone());
            }
            if routes.closed || routes.live.len() >= MAX_CALLS {
                return None;
            }
        }
        // Bind outside the pool lock. Concurrent first callers use the winner.
        let (local, worker) = open(proxy.clone())?;
        let mut routes = self.lock();
        if let Some((other, _)) = routes.live.get(&proxy) {
            worker.abort();
            return Some(other.clone());
        }
        if routes.closed || routes.live.len() >= MAX_CALLS {
            worker.abort();
            return None;
        }
        routes.live.insert(proxy, (local.clone(), worker));
        Some(local)
    }

    fn replace(&self, raw: &mut String) -> bool {
        let Some((scheme, _)) = raw.split_once("://") else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("socks5") && !scheme.eq_ignore_ascii_case("socks5h") {
            return false;
        }
        let local = Url::parse(raw)
            .ok()
            .filter(|url| {
                !raw.chars().any(char::is_control)
                    && url.host().is_some()
                    && matches!(url.path(), "" | "/")
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && url.port() != Some(0)
            })
            .and_then(|url| self.address(url));
        // Unavailable is a refusal for this route. Empty means inherit or direct.
        *raw = local.unwrap_or_else(|| "invalid://".to_owned());
        true
    }

    pub fn prepare(&self, msg: &mut ToHost) {
        let policy = match msg {
            ToHost::Providers {
                proxies, global, ..
            } => {
                for raw in proxies.values_mut().flat_map(|seats| seats.values_mut()) {
                    self.replace(raw);
                }
                global
            }
            ToHost::Validate { params, .. }
            | ToHost::Prompt { params, .. }
            | ToHost::Authorize { params, .. }
            | ToHost::ApiKey { params, .. } => {
                self.replace(&mut params.proxy);
                &mut params.global
            }
            ToHost::Usage { params, .. }
            | ToHost::Checkin { params, .. }
            | ToHost::LegacyCheckin { params, .. }
            | ToHost::SignOut { params, .. } => {
                self.replace(&mut params.proxy);
                &mut params.global
            }
            ToHost::Fetch { params, .. } => {
                self.replace(&mut params.proxy);
                &mut params.global
            }
            _ => return,
        };
        if let Some(policy) = policy {
            policy.http_socks = self.replace(&mut policy.http);
            policy.https_socks = self.replace(&mut policy.https);
        }
    }
}

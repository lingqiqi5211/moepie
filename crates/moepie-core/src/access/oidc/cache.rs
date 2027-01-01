//! Each listener owns its issuer refreshes. Dropping one request only stops
//! waiting for the shared result. Dropping the listener aborts pending reads.
use super::{
    Policy,
    signature::{SigningKey, Token},
    transport::{Access, Transport},
};
use reqwest::Url;
use serde_json::Value;
use std::net::IpAddr;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{Mutex as AsyncMutex, watch},
    task::JoinSet,
    time::Instant,
};

#[cfg(test)]
#[path = "../../../../../tests/unit-rust/src/oidc_issuer.rs"]
mod tests;

const FRESH: Duration = Duration::from_secs(3600);
const RETRY: Duration = Duration::from_secs(10);
type Keys = HashMap<String, SigningKey>;
#[derive(Default)]
struct Set {
    fetched: Option<Instant>,
    tried: Option<Instant>,
    keys: Keys,
    loading: Option<watch::Receiver<()>>,
}
impl Set {
    fn verify(&self, token: Token<'_>) -> Option<Value> {
        let key = self.keys.get(token.kid())?;
        token.verify(key)
    }
}
#[derive(Default)]
pub struct Issuers {
    sets: Mutex<HashMap<String, Arc<AsyncMutex<Set>>>>,
    transport: Arc<Transport>,
    refreshes: Mutex<JoinSet<()>>,
}
impl Issuers {
    fn entry(&self, issuer: &str) -> Option<Arc<AsyncMutex<Set>>> {
        let mut sets = self.sets.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(set) = sets.get(issuer) {
            return Some(set.clone());
        }
        if sets.len() >= 256 {
            sets.retain(|_, set| {
                Arc::strong_count(set) > 1
                    || set
                        .try_lock()
                        .is_ok_and(|s| s.tried.is_some_and(|t| t.elapsed() < RETRY))
            });
            if sets.len() >= 256 {
                return None;
            }
        }
        Some(sets.entry(issuer.to_owned()).or_default().clone())
    }
    /// A token never supplies the URL to fetch. Select an exact configured
    /// issuer before consulting even an existing set.
    pub async fn verify(&self, raw: &str, rules: &[Policy], own: &[IpAddr]) -> Option<Value> {
        self.verify_via(raw, rules, own, |_| Ok(None)).await
    }
    /// Reuse one listener network generation for discovery, keys and redirects.
    pub async fn verify_via(
        &self,
        raw: &str,
        rules: &[Policy],
        own: &[IpAddr],
        proxy: impl Fn(&Url) -> Result<Option<Url>, super::Error> + Send + Sync + 'static,
    ) -> Option<Value> {
        self.verify_via_async(raw, rules, own, move |url| std::future::ready(proxy(&url)))
            .await
    }
    /// Only an actual discovery or key request consults the network policy.
    pub async fn verify_via_async<F>(
        &self,
        raw: &str,
        rules: &[Policy],
        own: &[IpAddr],
        proxy: impl Fn(Url) -> F + Send + Sync + 'static,
    ) -> Option<Value>
    where
        F: Future<Output = Result<Option<Url>, super::Error>> + Send + 'static,
    {
        let token = Token::parse(raw)?;
        let issuer = &rules.iter().find(|r| r.issuer == token.issuer())?.issuer;
        let slot = self.entry(issuer)?;
        let mut set = slot.lock().await;
        let stale =
            set.fetched.is_none_or(|t| t.elapsed() > FRESH) || !set.keys.contains_key(token.kid());
        if !stale {
            return set.verify(token);
        }
        let mut done = if let Some(rx) = set.loading.as_ref().filter(|rx| rx.has_changed().is_ok())
        {
            rx.clone()
        } else if set.tried.is_some_and(|t| t.elapsed() < RETRY) {
            return set.verify(token);
        } else {
            let url = Url::parse(issuer).ok()?;
            let (tx, rx) = watch::channel(());
            set.tried = Some(Instant::now());
            set.loading = Some(rx.clone());
            let target = slot.clone();
            let transport = self.transport.clone();
            let name = issuer.clone();
            let own = own.to_vec();
            let mut tasks = self.refreshes.lock().unwrap_or_else(|e| e.into_inner());
            while tasks.try_join_next().is_some() {}
            tasks.spawn(async move {
                let access = Access {
                    issuer: url,
                    own: &own,
                    proxy: &|url| Box::pin(proxy(url)),
                };
                let keys = transport.fetch(&name, &access).await;
                let mut set = target.lock().await;
                if let Some(keys) = keys {
                    set.keys = keys;
                    set.fetched = Some(Instant::now());
                }
                set.loading = None;
                // Closing also wakes waiters on cancellation or a task panic.
                drop(tx);
            });
            rx
        };
        drop(set);
        let _ = done.changed().await;
        slot.lock().await.verify(token)
    }
}

impl Transport {
    async fn fetch(&self, issuer: &str, access: &Access<'_>) -> Option<Keys> {
        let discovery = format!("{issuer}/.well-known/openid-configuration");
        let document = self.get(&discovery, access).await?;
        if document["issuer"].as_str()?.trim_end_matches('/') != issuer {
            return None;
        }
        let set = self.get(document["jwks_uri"].as_str()?, access).await?;
        let keys: Keys = set["keys"]
            .as_array()?
            .iter()
            .filter_map(|k| {
                let id = k.get("kid").map_or(Some(""), Value::as_str)?;
                Some((id.to_owned(), SigningKey::parse(k)?))
            })
            .collect();
        (!keys.is_empty()).then_some(keys)
    }
}

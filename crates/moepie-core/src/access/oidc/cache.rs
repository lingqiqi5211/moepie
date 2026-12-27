//! Per-listener key sets. Serializing a refresh per issuer coalesces misses.
//! A cancelled fetch releases the lock and leaves the last good set intact.
use super::{
    Policy,
    signature::{SigningKey, Token},
    transport::{Access, AsyncProxyLookup, ProxyLookup},
};
use serde_json::Value;
use std::net::IpAddr;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Mutex as AsyncMutex, time::Instant};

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
}
#[derive(Default)]
pub struct Issuers {
    sets: Mutex<HashMap<String, Arc<AsyncMutex<Set>>>>,
    transport: super::transport::Transport,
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
        self.verify_via(raw, rules, own, &|_| Ok(None)).await
    }
    /// Reuse one listener network generation for discovery, keys and redirects.
    pub async fn verify_via(
        &self,
        raw: &str,
        rules: &[Policy],
        own: &[IpAddr],
        proxy: &ProxyLookup<'_>,
    ) -> Option<Value> {
        self.verify_via_async(raw, rules, own, &|url| {
            Box::pin(std::future::ready(proxy(&url)))
        })
        .await
    }
    /// Only an actual discovery or key request consults the network policy.
    pub async fn verify_via_async<'a>(
        &self,
        raw: &str,
        rules: &[Policy],
        own: &'a [IpAddr],
        proxy: &'a AsyncProxyLookup<'a>,
    ) -> Option<Value> {
        let token = Token::parse(raw)?;
        let issuer = &rules.iter().find(|r| r.issuer == token.issuer())?.issuer;
        let slot = self.entry(issuer)?;
        let mut set = slot.lock().await;
        let stale =
            set.fetched.is_none_or(|t| t.elapsed() > FRESH) || !set.keys.contains_key(token.kid());
        if stale && set.tried.is_none_or(|t| t.elapsed() >= RETRY) {
            set.tried = Some(Instant::now());
            let access = Access {
                issuer: reqwest::Url::parse(issuer).ok()?,
                own,
                proxy,
            };
            if let Some(keys) = self.fetch(issuer, &access).await {
                set.keys = keys;
                set.fetched = Some(Instant::now());
            }
        }
        let key = set.keys.get(token.kid())?;
        token.verify(key)
    }
    async fn fetch(&self, issuer: &str, access: &Access<'_>) -> Option<Keys> {
        let discovery = format!("{issuer}/.well-known/openid-configuration");
        let document = self.transport.get(&discovery, access).await?;
        if document["issuer"].as_str()?.trim_end_matches('/') != issuer {
            return None;
        }
        let set = self
            .transport
            .get(document["jwks_uri"].as_str()?, access)
            .await?;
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

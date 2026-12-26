//! Attribute only direct connect failures. One in-flight check per listener.
use super::*;
use crate::live::Network;
use futures_util::{StreamExt, stream::FuturesUnordered};
use moepie_core::providers::ProviderSettings;
use std::{net::IpAddr, sync::Mutex};

#[derive(Default)]
pub(crate) struct Health {
    heard: Mutex<Option<Instant>>,
    sample: tokio::sync::Mutex<Option<(Instant, bool)>>,
}
impl Health {
    pub(crate) fn heard(&self) {
        *self.heard.lock().unwrap() = Some(Instant::now());
    }
    fn recent(&self) -> bool {
        self.heard
            .lock()
            .unwrap()
            .is_some_and(|at| at.elapsed() < Duration::from_secs(15))
    }
    pub(super) async fn offline(&self, frame: &Frame, provider: &str) -> bool {
        let Some(network) = frame.network.as_deref() else {
            return false;
        };
        if self.recent() {
            return false;
        }
        let mut sample = self.sample.lock().await;
        if self.recent() {
            return false;
        }
        if let Some((at, off)) = *sample
            && at.elapsed() < Duration::from_secs(5)
        {
            return off;
        }
        let off =
            !network.has_interface().await || unreachable(network, others(frame, provider)).await;
        *sample = Some((Instant::now(), off));
        off && !self.recent()
    }
}

type Host = (String, u16);
fn hosts(p: &ProviderSettings) -> impl Iterator<Item = Host> + '_ {
    let e = &p.endpoints;
    [&e.chat, &e.responses, &e.anthropic, &e.gemini]
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let url = reqwest::Url::parse(s).ok()?;
            let host = url.host_str()?.trim_matches(['[', ']']);
            Some((host.to_owned(), url.port_or_known_default()?))
        })
}
fn near(host: &str) -> bool {
    if let Ok(ip) = host.parse::<IpAddr>() {
        let ip = ip.to_canonical();
        return ip.is_loopback()
            || ip.is_unspecified()
            || match ip {
                IpAddr::V4(v) => v.is_private() || v.is_link_local(),
                IpAddr::V6(v) => v.is_unique_local() || v.is_unicast_link_local(),
            };
    }
    !host.contains('.') || host.ends_with(".localhost") || host.ends_with(".local")
}
fn others(frame: &Frame, provider: &str) -> Vec<Host> {
    let all = &frame.generation.providers;
    let own: Vec<_> = all.get(provider).into_iter().flat_map(hosts).collect();
    let mut out = Vec::new();
    for p in &all.providers {
        if p.id == provider || p.proxy.as_deref().is_some_and(|s| !s.is_empty()) {
            continue;
        }
        for addr in hosts(p) {
            if !near(&addr.0) && !own.contains(&addr) && !out.contains(&addr) {
                out.push(addr);
                if out.len() == 3 {
                    return out;
                }
            }
        }
    }
    out
}
async fn unreachable(network: &dyn Network, hosts: Vec<Host>) -> bool {
    if hosts.is_empty() {
        return false;
    }
    let mut checks: FuturesUnordered<_> = hosts
        .iter()
        .map(|(host, port)| {
            tokio::time::timeout(Duration::from_secs(2), network.reaches(host, *port))
        })
        .collect();
    while let Some(result) = checks.next().await {
        if matches!(result, Ok(true)) {
            return false;
        }
    }
    true
}

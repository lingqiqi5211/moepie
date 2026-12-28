//! The native plugin host applies this policy to each actual fetch URL.
use super::{Clients, Proxies, system_proxy};
use moepie_core::plugins::rpc::ProxyPolicy;

impl Clients {
    /// Legacy plugin inheritance uses the environment for both schemes when
    /// any proxy variable is configured, even if one scheme remains direct.
    pub(crate) fn plugin_proxy_policy(&self) -> ProxyPolicy {
        if self.fixed_endpoints {
            return ProxyPolicy::default();
        }
        if !self.global.is_empty() {
            return ProxyPolicy {
                http: self.global.clone(),
                https: self.global.clone(),
                ..Default::default()
            };
        }
        let p = &self.proxies;
        if from_environment(p) {
            let or_all = |choice: &str| {
                if choice.is_empty() {
                    p.all.clone()
                } else {
                    choice.to_owned()
                }
            };
            return ProxyPolicy {
                http: or_all(&p.http),
                https: or_all(&p.https),
                bypass: p
                    .no_proxy
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect(),
                ..Default::default()
            };
        }
        let (address, bypass) = self.system.as_ref().map_or_else(
            || (p.system.clone(), p.bypass.clone()),
            system_proxy::Monitor::plugin_source,
        );
        ProxyPolicy {
            http: address.clone(),
            https: address,
            bypass,
            system: true,
            ..Default::default()
        }
    }

    pub(crate) async fn ready_plugin_proxy(&self) {
        if self.global.is_empty()
            && !from_environment(&self.proxies)
            && let Some(system) = &self.system
        {
            system.ready().await;
        }
    }
}

fn from_environment(p: &Proxies) -> bool {
    [&p.http, &p.https, &p.all]
        .iter()
        .any(|value| !value.is_empty())
}

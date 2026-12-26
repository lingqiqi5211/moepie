//! Serialize policy publication, listener moves and conditional rollback.
use super::{Control, Environment, Outcome, policy};
use crate::{
    listen::{Place, Problem, interfaces},
    live::Runtime,
    wsl::{Look, Seen},
};
use moepie_core::gateway_settings::{GatewayFile, GatewaySettings};
use moepie_gateway::guard::{
    Guard,
    allow::{Wsl, WslKey},
};
use std::{sync::Arc, time::Duration};
use tokio::{sync::watch, time::sleep};

pub(super) struct Owner {
    pub runtime: Arc<Runtime>,
    pub input: watch::Receiver<()>,
    pub settings: Arc<GatewaySettings>,
    pub env: Environment,
    pub place: Place,
    pub publish: watch::Sender<Guard>,
    pub applied: watch::Sender<Outcome>,
    pub look: Option<Look>,
}

fn same(a: &GatewaySettings, b: &GatewaySettings) -> bool {
    a.port == b.port
        && a.lan == b.lan
        && a.allow_ips == b.allow_ips
        && a.cors_origins == b.cors_origins
}

#[derive(Default)]
struct Network {
    seen: Seen,
    wsl: Option<Wsl>,
}
impl Network {
    async fn inspect(runtime: Arc<Runtime>, look: Option<Look>) -> Self {
        // OS enumeration can stall indefinitely. As for the WSL listeners,
        // shutdown must not have to join this read in Tokio's blocking pool.
        let (send, receive) = tokio::sync::oneshot::channel();
        let dir = runtime.root.clone();
        let _ = std::thread::Builder::new().spawn(move || {
            let _ = send.send(Self::read(&dir, look));
        });
        receive.await.unwrap_or_default()
    }
    fn read(dir: &std::path::Path, look: Option<Look>) -> Self {
        let Some(look) = look else {
            let own = interfaces::read()
                .map(|v| interfaces::own(&v))
                .unwrap_or_default();
            return Self {
                seen: Seen {
                    own,
                    ..Seen::default()
                },
                wsl: None,
            };
        };
        let seen = look().unwrap_or_default();
        let wsl = WslKey::load(dir).ok().flatten().map(|key| {
            let networks: Vec<_> = seen.networks.iter().map(ToString::to_string).collect();
            let prefixes: Vec<_> = networks.iter().map(String::as_str).collect();
            Wsl::new(key, &prefixes, seen.vias.clone())
        });
        Self { seen, wsl }
    }
}
impl Owner {
    pub async fn follow(mut self, control: Control) {
        let mut network = Network::default();
        loop {
            // A slow interface lookup must not hold up a settings change. Keep
            // just one outstanding read even under a stream of publications.
            let inspect = Network::inspect(self.runtime.clone(), self.look.clone());
            tokio::pin!(inspect);
            loop {
                tokio::select! {
                    result = &mut inspect => {
                        network = result;
                        self.install(&self.place, &self.settings, &network);
                        break;
                    }
                    changed = self.input.changed() => {
                        if changed.is_err() { return; }
                        self.apply(&control, &network).await;
                    }
                }
            }
            let delay = sleep(Duration::from_secs(1));
            tokio::pin!(delay);
            loop {
                tokio::select! {
                    () = &mut delay => break,
                    changed = self.input.changed() => {
                        if changed.is_err() { return; }
                        self.apply(&control, &network).await;
                    }
                }
            }
        }
    }
    fn install(&self, place: &Place, settings: &GatewaySettings, network: &Network) {
        let mut next = policy(place, Some(settings), &self.env);
        next.own = network
            .seen
            .own
            .iter()
            .take(256)
            .map(|ip| ip.to_canonical())
            .collect();
        next.wsl = network.wsl.clone();
        self.publish.send_modify(|guard| {
            next.hosts.clone_from(&guard.policy.hosts);
            guard.policy = Arc::new(next);
        });
    }
    async fn apply(&mut self, control: &Control, network: &Network) {
        let next = self.runtime.pin().generation.settings.clone();
        if same(&next, &self.settings) {
            return;
        }
        let mut result = self.change(control, &next, network).await;
        if result.is_ok() {
            self.settings = next;
        } else {
            self.install(&self.place, &self.settings, network);
            let runtime = self.runtime.clone();
            let old = self.settings.clone();
            if !matches!(
                tokio::task::spawn_blocking(move || restore(&runtime, &old, &next)).await,
                Ok(Ok(()))
            ) {
                result = Err(Problem::Failed(
                    "cannot restore the previous listener settings".into(),
                ));
            }
        }
        let _ = self.applied.send_replace(result);
    }
    async fn change(
        &mut self,
        control: &Control,
        next: &GatewaySettings,
        network: &Network,
    ) -> Outcome {
        let place = Place::new(&self.env.addr, Some(next))?;
        let at = control.address().ok_or(Problem::Stopping)?;
        let moved = self.place != place;
        let addresses = if moved {
            place.addresses().await?
        } else {
            Vec::new()
        };
        // A pinned ephemeral listener keeps the actual port allocated at open.
        let move_socket = moved && place.port() != 0 && !crate::listen::same(at, &addresses);
        let _lease = if move_socket {
            Some(control.gate.try_write().map_err(|_| Problem::Shared)?)
        } else {
            None
        };
        let transition = async {
            if move_socket {
                control.listener.relisten(addresses).await
            } else {
                Ok(at)
            }
        };
        let bound =
            publish_around(&place, || self.install(&place, next, network), transition).await?;
        self.place = place;
        Ok(bound)
    }
}

/// On expansion even the very first accept sees the new policy. On withdrawal
/// keep it in effect until the old listener has acknowledged closure.
pub(super) async fn publish_around(
    place: &Place,
    install: impl FnOnce(),
    transition: impl Future<Output = Outcome>,
) -> Outcome {
    if place.serves_others() {
        install();
        transition.await
    } else {
        let at = transition.await?;
        install();
        Ok(at)
    }
}

// Restore only our fields, on the exact revision read here. Do not overwrite
// an intervening user edit or an unrelated change from a background worker.
fn restore(runtime: &Runtime, old: &GatewaySettings, rejected: &GatewaySettings) -> Result<(), ()> {
    let file = GatewayFile::open(&runtime.root).map_err(|_| ())?;
    let current = file.snapshot();
    if same(&current.settings, rejected) {
        let mut restored = current.settings.clone();
        restored.lan = old.lan;
        restored.port = old.port;
        restored.allow_ips.clone_from(&old.allow_ips);
        restored.cors_origins.clone_from(&old.cors_origins);
        file.replace(&current.revision(), restored)
            .map_err(|_| ())?;
    }
    runtime.reload().map_err(|_| ())?;
    Ok(())
}

//! Serialize listener moves with a conservative policy on both sockets.
use super::{Control, Environment, Outcome, policy};
use crate::{
    listen::{Place, Problem},
    live::Runtime,
};
use moepie_core::gateway_settings::{Error, GatewayFile, GatewaySettings};
use moepie_gateway::guard::{Guard, Policy};
use std::sync::Arc;
use tokio::sync::watch;

#[cfg(test)]
#[path = "../../../../tests/unit-rust/tests/assembly/reload.rs"]
mod tests;

pub(super) struct Owner {
    pub runtime: Arc<Runtime>,
    pub input: watch::Receiver<()>,
    pub settings: Arc<GatewaySettings>,
    pub rejected: Option<Arc<GatewaySettings>>,
    pub env: Environment,
    pub place: Place,
    pub publish: Arc<watch::Sender<Guard>>,
    pub applied: watch::Sender<Outcome>,
}

fn same(a: &GatewaySettings, b: &GatewaySettings) -> bool {
    a.port == b.port
        && a.lan == b.lan
        && a.allow_ips == b.allow_ips
        && a.cors_origins == b.cors_origins
}

impl Owner {
    pub async fn follow(mut self, control: Control) {
        while self.input.changed().await.is_ok() {
            self.apply(&control).await;
        }
    }
    async fn apply(&mut self, control: &Control) {
        let next = self.runtime.pin().generation.settings.clone();
        if same(&next, &self.settings) {
            self.rejected = None;
            return;
        }
        if self.rejected.as_ref().is_some_and(|bad| same(bad, &next)) {
            return;
        }
        let result = match self.change(control, &next).await {
            Ok(at) => {
                self.settings = next;
                self.rejected = None;
                Ok(at)
            }
            Err(problem) => {
                let rejected = next.clone();
                let runtime = self.runtime.clone();
                let old = self.settings.clone();
                let restored = tokio::task::spawn_blocking(move || {
                    let file = GatewayFile::open(&runtime.root).map_err(|e| e.to_string())?;
                    restore_file(&runtime, &old, &next, &file, |revision, settings| {
                        file.replace(revision, settings)
                    })
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                match restored {
                    Ok(()) => {
                        self.rejected = None;
                        Err(problem)
                    }
                    Err(reason) => {
                        self.rejected = Some(rejected);
                        Err(Problem::Rollback(Box::new(problem), reason))
                    }
                }
            }
        };
        let _ = self.applied.send_replace(result);
    }
    async fn change(&mut self, control: &Control, next: &GatewaySettings) -> Outcome {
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
        let next = policy(&place, Some(next), &self.env);
        let bound = if move_socket {
            let _lease = control.gate.try_write().map_err(|_| Problem::Shared)?;
            publish_around(&self.publish, next, control.listener.relisten(addresses)).await?
        } else {
            install(&self.publish, next);
            at
        };
        self.runtime
            .plugins
            .bound(place.local_address(bound.port()));
        self.place = place;
        Ok(bound)
    }
}

// A WSL scan can finish during a bind. Always carry the most recent result
// forward, including when reverting the listener fields after a failure.
fn install(publish: &watch::Sender<Guard>, mut next: Policy) {
    publish.send_modify(|guard| {
        next.hosts.clone_from(&guard.policy.hosts);
        next.lookup.clone_from(&guard.policy.lookup);
        next.wsl.clone_from(&guard.policy.wsl);
        guard.policy = Arc::new(next);
    });
}

pub(super) async fn publish_around(
    publish: &watch::Sender<Guard>,
    next: Policy,
    transition: impl Future<Output = Outcome>,
) -> Outcome {
    let old = publish.borrow().policy.clone();
    let mut both = next.clone();
    both.shared &= old.shared;
    both.allow.restrict(&old.allow);
    both.origins.retain(|origin| old.origins.contains(origin));
    install(publish, both);
    let result = transition.await;
    install(publish, if result.is_ok() { next } else { (*old).clone() });
    result
}

// A CAS conflict means another writer published. Re-read its revision and
// restore only if those listener fields are still the rejected ones. Reload
// notifies follow() of a newer listener choice without recursive retries.
fn restore_file(
    runtime: &Runtime,
    old: &GatewaySettings,
    rejected: &GatewaySettings,
    file: &GatewayFile,
    mut replace: impl FnMut(
        &str,
        GatewaySettings,
    ) -> Result<Arc<moepie_core::gateway_settings::Document>, Error>,
) -> Result<(), String> {
    let mut current = file.snapshot();
    for attempt in 1..=4 {
        if !same(&current.settings, rejected) {
            break;
        }
        let mut restored = current.settings.clone();
        restored.lan = old.lan;
        restored.port = old.port;
        restored.allow_ips.clone_from(&old.allow_ips);
        restored.cors_origins.clone_from(&old.cors_origins);
        match replace(&current.revision(), restored) {
            Ok(_) => break,
            Err(Error::Conflict) => {
                current = file.reload().map_err(|e| e.to_string())?;
                if attempt == 4 && same(&current.settings, rejected) {
                    return Err(Error::Conflict.to_string());
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    runtime.reload().map_err(|e| e.to_string())?;
    Ok(())
}

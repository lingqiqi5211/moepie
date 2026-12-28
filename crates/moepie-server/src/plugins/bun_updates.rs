//! The managed Bun release feed has its own cadence and leaves a busy
//! generation running on its existing executable.
use moepie_core::{clock::Clock, plugins::store::Store};
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::mpsc,
    time::{sleep, timeout},
};

const FIRST: Duration = Duration::from_secs(2 * 60);
const EVERY: Duration = Duration::from_secs(6 * 3600);
const BUDGET: Duration = Duration::from_secs(10 * 60);

fn eligible(store: &Store) -> bool {
    store.runtime.upgrade_eligible() && store.read().is_ok_and(|list| !list.plugins.is_empty())
}

pub(super) async fn run(store: Arc<Store>, clock: Arc<dyn Clock>, reload: mpsc::Sender<()>) {
    let mut delay = FIRST;
    loop {
        sleep(delay).await;
        let eligible = {
            let store = store.clone();
            tokio::task::spawn_blocking(move || eligible(&store))
                .await
                .unwrap_or(false)
        };
        if eligible {
            match timeout(BUDGET, store.runtime.check_upgrade(clock.now())).await {
                Ok(Ok(Some(_))) => {
                    let _ = reload.try_send(());
                }
                Ok(Ok(None)) => {}
                Ok(Err(_)) => eprintln!("gateway: could not check the managed Bun release"),
                Err(_) => eprintln!("gateway: managed Bun release check timed out"),
            }
        }
        delay = EVERY;
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/tests/serving/bun_updates.rs"]
mod tests;

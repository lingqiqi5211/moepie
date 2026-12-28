//! Package maintenance shares the serving host's quiet period and never
//! occupies the model-listing loop while waiting for a registry or installer.
use moepie_core::{
    clock::Clock,
    plugins::{
        Host,
        store::{Store, UpdateWait, local},
    },
};
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::mpsc,
    time::{sleep, timeout},
};

const FIRST: Duration = Duration::from_secs(30);
const EVERY: Duration = Duration::from_secs(3600);
const BUDGET: Duration = Duration::from_secs(10 * 60);

pub(super) async fn run(
    store: Arc<Store>,
    host: Host,
    clock: Arc<dyn Clock>,
    reload: mpsc::Sender<()>,
) {
    let mut wait = UpdateWait::default();
    let mut delay = FIRST;
    loop {
        sleep(delay).await;
        let has_packages = {
            let store = store.clone();
            tokio::task::spawn_blocking(move || {
                store
                    .read()
                    .is_ok_and(|list| list.plugins.iter().any(|entry| !local(&entry.spec)))
            })
            .await
            .unwrap_or(false)
        };
        if has_packages {
            let mut installed = false;
            let result = timeout(
                BUDGET,
                store.maintain_packages(clock.now(), &host, &mut wait, || installed = true),
            )
            .await;
            if installed {
                let _ = reload.try_send(());
            }
            match result {
                Ok(Ok(())) => {}
                Ok(Err(_)) => eprintln!("gateway: some plugin packages could not be updated"),
                Err(_) => eprintln!("gateway: plugin package maintenance timed out"),
            }
        } else {
            wait = UpdateWait::default();
        }
        delay = wait.next_look(EVERY, host.quiet_in());
    }
}

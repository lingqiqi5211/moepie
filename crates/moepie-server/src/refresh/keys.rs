use super::{Workers, wait};
use moepie_core::{access::KeyStore, clock::Clock};
use std::{sync::Arc, time::Duration};

impl Workers {
    pub(crate) fn prune(&mut self, keys: KeyStore, clock: Arc<dyn Clock>) {
        let mut stop = self.stop.subscribe();
        self.tasks.push(tokio::spawn(async move {
            loop {
                let store = keys.clone();
                let now = clock.now();
                // Keep ownership through the entire file update, even during shutdown.
                let _ = tokio::task::spawn_blocking(move || store.prune(now)).await;
                if !wait(&mut stop, Duration::from_secs(600)).await {
                    break;
                }
            }
        }));
    }
}

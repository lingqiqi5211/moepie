use super::{Entry, EntryOp, Error, Location, Platform, SERVICE, Secret, Slot};
use keyring_core::{Entry as Credential, Error as KeyringError, api::CredentialStoreApi};
use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};
use tokio::{sync::Mutex, task::spawn_blocking, time::timeout};
use windows_native_keyring_store::Store;

const LIMIT: Duration = Duration::from_secs(15);
static CREDENTIAL_IO: Mutex<()> = Mutex::const_new(());

pub(super) fn location(home: &Path) -> Result<Location, Error> {
    let prefix = format!("{SERVICE}:");
    let config = HashMap::from([("prefix", prefix.as_str()), ("divider", ""), ("suffix", "")]);
    let store = Store::new_with_configuration(&config).map_err(keyring_error)?;
    Ok(Location::keyring(
        home,
        Platform::Windows,
        Arc::new(Windows(store)),
    ))
}

struct Windows(Arc<Store>);

impl Windows {
    async fn run<T: Send + 'static>(
        &self,
        slot: Slot,
        op: impl FnOnce(Credential) -> Result<T, KeyringError> + Send + 'static,
    ) -> Result<T, Error> {
        let store = self.0.clone();
        timeout(LIMIT, async move {
            let guard = CREDENTIAL_IO.lock().await;
            spawn_blocking(move || {
                // WinCred cannot cancel a dispatched native call. Keep the gate
                // until it finishes even if the caller times out or is dropped.
                let _guard = guard;
                let modifiers = HashMap::from([("persistence", "Local")]);
                let credential = store.build("", slot.account(), Some(&modifiers))?;
                op(credential)
            })
            .await
            .map_err(|_| Error::Storage)?
            .map_err(keyring_error)
        })
        .await
        .map_err(|_| Error::Timeout)?
    }
}

impl Entry for Windows {
    fn read(&self, slot: Slot) -> EntryOp<'_, Option<Secret>> {
        Box::pin(self.run(slot, |entry| match entry.get_secret() {
            Ok(bytes) => Ok(Some(Secret(bytes))),
            Err(KeyringError::NoEntry) => Ok(None),
            Err(error) => Err(error),
        }))
    }

    fn write<'a>(&'a self, slot: Slot, bytes: &'a Secret) -> EntryOp<'a, ()> {
        let bytes = Secret(bytes.0.clone());
        Box::pin(self.run(slot, move |entry| entry.set_secret(&bytes.0)))
    }

    fn remove(&self, slot: Slot) -> EntryOp<'_, ()> {
        Box::pin(self.run(slot, |entry| match entry.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(error) => Err(error),
        }))
    }
}

fn keyring_error(error: KeyringError) -> Error {
    match error {
        KeyringError::NoStorageAccess(_) => Error::Refused,
        _ => Error::Storage,
    }
}

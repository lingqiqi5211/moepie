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

    fn change<'a>(
        &'a self,
        slot: Slot,
        expected: Option<&'a [u8]>,
        replacement: Option<&'a [u8]>,
    ) -> EntryOp<'a, ()> {
        let expected = expected.map(<[u8]>::to_vec);
        let replacement = replacement.map(<[u8]>::to_vec);
        Box::pin(async move {
            self.run(slot, move |entry| {
                let actual = match entry.get_secret() {
                    Ok(bytes) => Some(bytes),
                    Err(KeyringError::NoEntry) => None,
                    Err(error) => return Err(error),
                };
                if actual != expected {
                    return Ok(Err(Error::Conflict));
                }
                match replacement {
                    Some(bytes) => entry.set_secret(&bytes),
                    None if actual.is_some() => entry.delete_credential(),
                    None => Ok(()),
                }
                .map(Ok)
            })
            .await?
        })
    }
}

fn keyring_error(error: KeyringError) -> Error {
    match error {
        KeyringError::NoStorageAccess(_) => Error::Refused,
        _ => Error::Storage,
    }
}

#[cfg(test)]
#[path = "../../../../../../tests/unit-rust/src/private/antigravity_windows.rs"]
mod tests;

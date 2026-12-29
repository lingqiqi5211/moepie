use super::{
    Entry, EntryOp, Error, Files, Location, Platform, SERVICE, Secret, Slot, require_value,
};
use secret_service::{Collection, EncryptionType, Item, SecretService};
use std::{
    env,
    ffi::OsStr,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::time::timeout;
use zbus::{
    Address, Connection,
    address::{
        Transport,
        transport::{Unix, UnixSocket},
    },
    connection::Builder,
    fdo::DBusProxy,
    zvariant::OwnedObjectPath,
};

const NAME: &str = "org.freedesktop.secrets";
const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
const MIME: &str = "text/plain; charset=utf8";
const PROBE: Duration = Duration::from_secs(2);
const REQUEST: Duration = Duration::from_secs(15);

pub(super) async fn location(home: &Path) -> Result<Location, Error> {
    if uses_wsl_files(
        env::var_os("WSL_DISTRO_NAME").as_deref(),
        env::var_os("WSL_INTEROP").as_deref(),
        Path::new("/proc/sys/fs/binfmt_misc/WSLInterop").exists(),
    ) {
        return Ok(Location::files(home));
    }
    let Some(conn) = probe().await? else {
        return Ok(Location {
            home: home.into(),
            entry: Arc::new(Fallback(Files(home.into()))),
            platform: None,
        });
    };
    let store = timeout(REQUEST, async move {
        let service = SecretService::connect_with_existing(EncryptionType::Dh, conn)
            .await
            .map_err(service_error)?;
        let path = preferred(&service).await?.collection_path;
        Ok::<_, Error>(Linux { service, path })
    })
    .await
    .map_err(|_| Error::Timeout)??;
    Ok(Location::keyring(home, Platform::Linux, Arc::new(store)))
}

fn uses_wsl_files(distro: Option<&OsStr>, interop: Option<&OsStr>, registered: bool) -> bool {
    registered
        || [distro, interop]
            .into_iter()
            .flatten()
            .any(|v| !v.is_empty())
}

fn default_socket() -> Result<Address, Error> {
    let dir = if let Some(dir) = env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        PathBuf::from(dir)
    } else {
        let status = std::fs::read_to_string("/proc/self/status").map_err(|_| Error::Storage)?;
        let uid = status
            .lines()
            .find_map(|line| line.strip_prefix("Uid:"))
            .and_then(|line| line.split_ascii_whitespace().nth(1))
            .and_then(|uid| uid.parse::<u32>().ok())
            .ok_or(Error::Storage)?;
        Path::new("/run/user").join(uid.to_string())
    };
    Ok(Address::new(Transport::Unix(Unix::new(UnixSocket::File(
        dir.join("bus"),
    )))))
}

fn session_address(
    configured: Option<&OsStr>,
    default: impl FnOnce() -> Result<Address, Error>,
) -> Result<(Address, bool), Error> {
    match configured.filter(|addr| !addr.is_empty()) {
        Some(addr) => {
            let addr = addr.to_str().ok_or(Error::Storage)?;
            Ok((addr.parse().map_err(|_| Error::Storage)?, false))
        }
        None => Ok((default()?, true)),
    }
}

async fn probe() -> Result<Option<Connection>, Error> {
    let configured = env::var_os("DBUS_SESSION_BUS_ADDRESS");
    let (address, implicit) = session_address(configured.as_deref(), default_socket)?;
    let builder = Builder::address(address).map_err(|_| Error::Storage)?;
    timeout(PROBE, async {
        let conn = match builder.build().await {
            Ok(conn) => conn,
            Err(zbus::Error::InputOutput(error))
                if implicit
                    && matches!(
                        error.kind(),
                        ErrorKind::NotFound | ErrorKind::ConnectionRefused
                    ) =>
            {
                return Ok(None);
            }
            Err(_) => return Err(Error::Storage),
        };
        let dbus = DBusProxy::new(&conn).await.map_err(|_| Error::Storage)?;
        let name = NAME.try_into().map_err(|_| Error::Storage)?;
        if dbus
            .name_has_owner(name)
            .await
            .map_err(|_| Error::Storage)?
            || dbus
                .list_activatable_names()
                .await
                .map_err(|_| Error::Storage)?
                .iter()
                .any(|name| name.as_str() == NAME)
        {
            Ok(Some(conn))
        } else {
            Ok(None)
        }
    })
    .await
    .map_err(|_| Error::Timeout)?
}

struct Fallback(Files);

impl Fallback {
    async fn check(&self) -> Result<(), Error> {
        if probe().await?.is_some() {
            return Err(Error::Conflict);
        }
        Ok(())
    }
}

impl Entry for Fallback {
    fn read(&self, slot: Slot) -> EntryOp<'_, Option<Secret>> {
        Box::pin(async move {
            self.check().await?;
            self.0.read(slot).await
        })
    }

    fn change<'a>(
        &'a self,
        slot: Slot,
        expected: Option<&'a [u8]>,
        replacement: Option<&'a [u8]>,
    ) -> EntryOp<'a, ()> {
        Box::pin(async move {
            self.check().await?;
            self.0.change(slot, expected, replacement).await
        })
    }
}

struct Linux {
    service: SecretService<'static>,
    path: OwnedObjectPath,
}

async fn preferred<'a>(service: &'a SecretService<'_>) -> Result<Collection<'a>, Error> {
    let all = service.get_all_collections().await.map_err(service_error)?;
    if let Some(login) = all
        .into_iter()
        .find(|c| c.collection_path.as_str() == LOGIN)
    {
        return Ok(login);
    }
    service
        .get_default_collection()
        .await
        .map_err(service_error)
}

impl Linux {
    async fn collection(&self) -> Result<Collection<'_>, Error> {
        let collection = preferred(&self.service).await?;
        if collection.collection_path != self.path {
            return Err(Error::Conflict);
        }
        if collection.is_locked().await.map_err(service_error)? {
            collection.unlock().await.map_err(service_error)?;
        }
        Ok(collection)
    }
}

async fn find<'a>(collection: &'a Collection<'_>, slot: Slot) -> Result<Option<Item<'a>>, Error> {
    let mut items = collection
        .search_items(slot.linux_attributes().into())
        .await
        .map_err(service_error)?;
    if items.len() > 1 {
        return Err(Error::Conflict);
    }
    let item = items.pop();
    if let Some(item) = &item
        && item.is_locked().await.map_err(service_error)?
    {
        item.unlock().await.map_err(service_error)?;
    }
    Ok(item)
}

impl Entry for Linux {
    fn read(&self, slot: Slot) -> EntryOp<'_, Option<Secret>> {
        Box::pin(async move {
            timeout(REQUEST, async {
                let collection = self.collection().await?;
                let Some(item) = find(&collection, slot).await? else {
                    return Ok(None);
                };
                item.get_secret()
                    .await
                    .map(|bytes| Some(Secret(bytes)))
                    .map_err(service_error)
            })
            .await
            .map_err(|_| Error::Timeout)?
        })
    }

    fn change<'a>(
        &'a self,
        slot: Slot,
        expected: Option<&'a [u8]>,
        replacement: Option<&'a [u8]>,
    ) -> EntryOp<'a, ()> {
        Box::pin(async move {
            timeout(REQUEST, async {
                let collection = self.collection().await?;
                if let Some(item) = find(&collection, slot).await? {
                    let bytes = item.get_secret().await.map_err(service_error)?;
                    require_value(Some(Secret(bytes)), expected)?;
                    return match replacement {
                        Some(bytes) => item.set_secret(bytes, MIME).await,
                        None => item.delete().await,
                    }
                    .map_err(|_| Error::Recovery);
                }
                require_value(None, expected)?;
                let Some(bytes) = replacement else {
                    return Ok(());
                };
                // Secret Service has no create-if-absent. Replacing here can
                // destroy an external sign-in created since the search. Keep
                // both items if they race, and let switch readback stop safely.
                collection
                    .create_item(SERVICE, slot.linux_attributes().into(), bytes, false, MIME)
                    .await
                    .map(|_| ())
                    .map_err(|_| Error::Recovery)
            })
            .await
            .map_err(|_| Error::Timeout)?
        })
    }
}

fn service_error(error: secret_service::Error) -> Error {
    match error {
        secret_service::Error::Locked | secret_service::Error::Prompt => Error::Refused,
        _ => Error::Storage,
    }
}

#[cfg(test)]
#[path = "../../../../../../tests/unit-rust/src/private/antigravity_linux.rs"]
mod tests;

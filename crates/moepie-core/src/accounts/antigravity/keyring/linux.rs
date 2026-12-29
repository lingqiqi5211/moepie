use super::{Entry, EntryOp, Error, Files, Location, Platform, SERVICE, Secret, Slot};
use secret_service::{Collection, EncryptionType, Item, SecretService};
use std::{io::ErrorKind, path::Path, sync::Arc, time::Duration};
use tokio::time::timeout;
use zbus::{Connection, fdo::DBusProxy, zvariant::OwnedObjectPath};

const NAME: &str = "org.freedesktop.secrets";
const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
const MIME: &str = "text/plain; charset=utf8";
const PROBE: Duration = Duration::from_secs(2);
const REQUEST: Duration = Duration::from_secs(15);

pub(super) async fn location(home: &Path) -> Result<Location, Error> {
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

async fn probe() -> Result<Option<Connection>, Error> {
    timeout(PROBE, async {
        let conn = match Connection::session().await {
            Ok(conn) => conn,
            Err(zbus::Error::InputOutput(error))
                if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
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

    fn write<'a>(&'a self, slot: Slot, bytes: &'a Secret) -> EntryOp<'a, ()> {
        Box::pin(async move {
            self.check().await?;
            self.0.write(slot, bytes).await
        })
    }

    fn remove(&self, slot: Slot) -> EntryOp<'_, ()> {
        Box::pin(async move {
            self.check().await?;
            self.0.remove(slot).await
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

    fn write<'a>(&'a self, slot: Slot, bytes: &'a Secret) -> EntryOp<'a, ()> {
        Box::pin(async move {
            timeout(REQUEST, async {
                let collection = self.collection().await?;
                if let Some(item) = find(&collection, slot).await? {
                    return item
                        .set_secret(&bytes.0, MIME)
                        .await
                        .map_err(|_| Error::Recovery);
                }
                collection
                    .create_item(
                        SERVICE,
                        slot.linux_attributes().into(),
                        &bytes.0,
                        false,
                        MIME,
                    )
                    .await
                    .map(|_| ())
                    .map_err(|_| Error::Recovery)
            })
            .await
            .map_err(|_| Error::Timeout)?
        })
    }

    fn remove(&self, slot: Slot) -> EntryOp<'_, ()> {
        Box::pin(async move {
            timeout(REQUEST, async {
                let collection = self.collection().await?;
                if let Some(item) = find(&collection, slot).await? {
                    item.delete().await.map_err(|_| Error::Recovery)?;
                }
                Ok(())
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

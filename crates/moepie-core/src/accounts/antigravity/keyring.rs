use super::Track;
use crate::{
    fs_store::{self, Access},
    logins::{Error, Secret},
    secrets::Security,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    future::Future,
    io::ErrorKind,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

const SERVICE: &str = "gemini";
const B64: &str = "go-keyring-base64:";
const HEX: &str = "go-keyring-encoded:";
const FILE: &str = ".gemini/antigravity-cli/antigravity-oauth-token";
const LIMIT: u64 = 1 << 20;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Slot {
    Legacy,
    Unified,
}

impl From<Track> for Slot {
    fn from(track: Track) -> Self {
        match track {
            Track::Legacy => Self::Legacy,
            Track::Unified => Self::Unified,
        }
    }
}

impl Slot {
    pub fn account(self) -> &'static str {
        match self {
            Self::Legacy => "antigravity",
            Self::Unified => "antigravity-unified",
        }
    }
    pub fn windows_target(self) -> String {
        format!("{SERVICE}:{}", self.account())
    }
    pub fn linux_attributes(self) -> [(&'static str, &'static str); 2] {
        [("service", SERVICE), ("username", self.account())]
    }
    fn file(self) -> &'static str {
        match self {
            Self::Legacy => FILE,
            Self::Unified => ".gemini/antigravity-cli/antigravity-oauth-token-unified",
        }
    }
}

pub type EntryOp<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;

/// A missing item is distinguishable from a refused, locked or failed read.
/// A write error after dispatch can represent an unknown external state.
pub trait Entry: Send + Sync {
    fn read(&self, slot: Slot) -> EntryOp<'_, Option<Secret>>;
    fn write<'a>(&'a self, slot: Slot, bytes: &'a Secret) -> EntryOp<'a, ()>;
    fn remove(&self, slot: Slot) -> EntryOp<'_, ()>;
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Platform {
    Windows,
    Mac,
    Linux,
}

#[derive(Clone)]
pub struct Location {
    home: PathBuf,
    entry: Arc<dyn Entry>,
    platform: Option<Platform>,
}

#[derive(Clone, Eq, PartialEq)]
pub(super) struct EntryValue {
    bytes: Vec<u8>,
    pub raw: String,
}

impl Location {
    pub fn files(home: &Path) -> Self {
        Self {
            home: home.into(),
            entry: Arc::new(Files(home.into())),
            platform: None,
        }
    }

    /// Test adapters use this same byte/slot boundary as the native stores.
    pub fn keyring(home: &Path, platform: Platform, entry: Arc<dyn Entry>) -> Self {
        Self {
            home: home.into(),
            entry,
            platform: Some(platform),
        }
    }

    /// Open the agy store for the active desktop session. Delegated CLI
    /// sign-in and refresh always use an isolated `files` location instead.
    #[allow(clippy::unused_async)] // Opening Secret Service is asynchronous on Linux.
    pub async fn system(home: &Path) -> Result<Self, Error> {
        #[cfg(target_os = "macos")]
        return Self::macos(home);
        #[cfg(windows)]
        return windows::location(home);
        #[cfg(target_os = "linux")]
        return linux::location(home).await;
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        {
            let _ = home;
            Err(Error::Unavailable)
        }
    }

    #[cfg(target_os = "macos")]
    pub fn macos(home: &Path) -> Result<Self, Error> {
        if std::env::var_os("SSH_CONNECTION").is_some_and(|v| !v.is_empty())
            && (exists(&home.join(Slot::Legacy.file()))?
                || exists(&home.join(Slot::Unified.file()))?)
        {
            return Ok(Self::files(home));
        }
        Ok(Self::keyring(
            home,
            Platform::Mac,
            Arc::new(Security::system()),
        ))
    }

    pub async fn read(&self, slot: Slot) -> Result<Option<String>, Error> {
        Ok(self.read_entry(slot).await?.map(|value| value.raw))
    }

    pub(super) async fn read_entry(&self, slot: Slot) -> Result<Option<EntryValue>, Error> {
        self.entry
            .read(slot)
            .await?
            .map(|bytes| {
                let raw = decode_keychain(&bytes.0)?;
                Ok(EntryValue {
                    bytes: bytes.0,
                    raw,
                })
            })
            .transpose()
    }

    pub(super) fn encode(&self, value: &str) -> EntryValue {
        let bytes = if self.platform == Some(Platform::Mac) {
            format!("{B64}{}", STANDARD.encode(value)).into_bytes()
        } else {
            value.as_bytes().to_vec()
        };
        EntryValue {
            bytes,
            raw: value.into(),
        }
    }

    pub(super) async fn write_entry(
        &self,
        slot: Slot,
        value: Option<&EntryValue>,
    ) -> Result<(), Error> {
        match value {
            Some(value) => self.entry.write(slot, &Secret(value.bytes.clone())).await,
            None => self.entry.remove(slot).await,
        }
    }

    fn selector(&self) -> PathBuf {
        let flag = if self.platform.is_some() {
            ".gemini/antigravity-unified-session"
        } else {
            ".gemini/antigravity-cli/antigravity-oauth-token-unified-session"
        };
        self.home.join(flag)
    }

    pub fn unified_active(&self) -> Result<bool, Error> {
        exists(&self.selector())
    }

    pub(super) fn select(&self, unified: bool) -> Result<(), Error> {
        let path = self.selector();
        if unified {
            if exists(&path)? {
                return Ok(());
            }
            fs_store::write_atomic(&path, b"", Access::Private).map_err(|_| Error::Storage)
        } else {
            remove_file(&path)
        }
    }
}

struct Files(PathBuf);
impl Entry for Files {
    fn read(&self, slot: Slot) -> EntryOp<'_, Option<Secret>> {
        Box::pin(async move {
            let path = self.0.join(slot.file());
            if !exists(&path)? {
                return Ok(None);
            }
            let size = path.symlink_metadata().map_err(|_| Error::Storage)?.len();
            if size > LIMIT {
                return Err(Error::Storage);
            }
            let bytes = fs_store::read(&path).map_err(|_| Error::Storage)?;
            match bytes {
                Some(bytes) if bytes.len() as u64 <= LIMIT => Ok(Some(Secret(bytes))),
                _ => Err(Error::Storage),
            }
        })
    }
    fn write<'a>(&'a self, slot: Slot, bytes: &'a Secret) -> EntryOp<'a, ()> {
        Box::pin(async move {
            let path = self.0.join(slot.file());
            exists(&path)?;
            fs_store::write_atomic(&path, &bytes.0, Access::Private).map_err(|_| Error::Storage)
        })
    }
    fn remove(&self, slot: Slot) -> EntryOp<'_, ()> {
        Box::pin(async move { remove_file(&self.0.join(slot.file())) })
    }
}

fn exists(path: &Path) -> Result<bool, Error> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(Error::Storage),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(Error::Storage),
    }
}

fn remove_file(path: &Path) -> Result<(), Error> {
    if exists(path)? {
        std::fs::remove_file(path).map_err(|_| Error::Storage)?;
    }
    Ok(())
}

impl Entry for Security {
    fn read(&self, slot: Slot) -> EntryOp<'_, Option<Secret>> {
        Box::pin(async move {
            match self.find(SERVICE, slot.account()).await {
                Ok(value) => Ok(Some(value)),
                Err(crate::secrets::Error::Missing) => Ok(None),
                Err(error) => Err(secret_error(error)),
            }
        })
    }
    fn write<'a>(&'a self, slot: Slot, bytes: &'a Secret) -> EntryOp<'a, ()> {
        Box::pin(async move {
            self.put_interactive(SERVICE, slot.account(), bytes)
                .await
                .map_err(secret_error)
        })
    }
    fn remove(&self, slot: Slot) -> EntryOp<'_, ()> {
        Box::pin(async move {
            self.remove(SERVICE, slot.account())
                .await
                .map_err(secret_error)
        })
    }
}

fn secret_error(error: crate::secrets::Error) -> Error {
    use crate::secrets::Error as Host;
    match error {
        Host::Refused | Host::Locked => Error::Refused,
        Host::Timeout => Error::Timeout,
        _ => Error::Storage,
    }
}

pub fn decode_keychain(bytes: &[u8]) -> Result<String, Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::Storage)?;
    let trimmed = text.trim();
    let unwrapped = decode_hex(trimmed).and_then(|decoded| {
        let text = String::from_utf8(decoded).ok()?;
        (text.trim_start().starts_with('{')
            || text.trim_start().starts_with(B64)
            || text.trim_start().starts_with(HEX))
        .then_some(text)
    });
    let decoded = unwrapped.as_deref().unwrap_or(trimmed).trim();
    let bytes = if let Some(value) = decoded.strip_prefix(B64) {
        STANDARD.decode(value).map_err(|_| Error::Storage)?
    } else if let Some(value) = decoded.strip_prefix(HEX) {
        decode_hex(value).ok_or(Error::Storage)?
    } else {
        return Ok(unwrapped.unwrap_or_else(|| text.to_owned()));
    };
    String::from_utf8(bytes).map_err(|_| Error::Storage)
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let (pairs, tail) = text.as_bytes().as_chunks::<2>();
    if !tail.is_empty() || pairs.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

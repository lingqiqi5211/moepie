//! Blocking configuration operations. Only explicit creation can initialize an
//! empty installation. A missing file on reload is an error, just like bad JSON.
use super::GatewaySettings;
use crate::providers::{ProviderError, store as files};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum Error {
    #[error("gateway settings file is missing")]
    Missing,
    #[error("gateway settings already exist")]
    Exists,
    #[error("gateway settings require a newer version")]
    NewerVersion,
    #[error("invalid gateway settings")]
    Invalid,
    #[error("cannot access gateway settings")]
    Io,
    #[error("cannot preserve gateway settings")]
    Backup,
    #[error("gateway settings have changed")]
    Conflict,
    #[error("gateway settings saved, but discovery port update failed")]
    Discovery,
}

impl From<ProviderError> for Error {
    fn from(error: ProviderError) -> Self {
        match error {
            ProviderError::Backup => Self::Backup,
            ProviderError::Conflict => Self::Conflict,
            _ => Self::Io,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    version: u64,
    revision: u64,
    pub settings: GatewaySettings,
    // Only migration may preserve an unusable proxy. Tie the exception to
    // that exact value so an unrelated edit or reload cannot admit a new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    legacy_proxy_hash: Option<String>,
}

impl Document {
    /// Include the contents so an editor that did not increment the counter
    /// cannot have its changes overwritten by a stale form.
    pub fn revision(&self) -> String {
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(self).expect("gateway JSON"))
        )
    }

    /// Validate a detached read before any write lock or backup is created.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        #[derive(Deserialize)]
        struct Header {
            version: u64,
        }
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        if !bytes.trim_ascii_start().starts_with(b"{") {
            return Err(Error::Invalid);
        }
        let header: Header = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        match header.version {
            1 => (),
            0 => return Err(Error::Invalid),
            _ => return Err(Error::NewerVersion),
        }
        let doc: Self = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        doc.validate()?;
        Ok(doc)
    }

    fn invalid_proxy_hash(settings: &GatewaySettings) -> Option<String> {
        crate::providers::config::check_proxy(Some(settings.proxy.trim()))
            .err()
            .map(|_| format!("{:x}", Sha256::digest(settings.proxy.as_bytes())))
    }

    fn validate(&self) -> Result<(), Error> {
        let s = &self.settings;
        if self.legacy_proxy_hash != Self::invalid_proxy_hash(s)
            || self.revision == 0
            || s.group_first_token < 0
            || !(-1..=240).contains(&s.group_patience)
            || !(0..=60).contains(&s.classify_timeout)
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

pub struct GatewayFile {
    path: PathBuf,
    public: PathBuf,
    current: Mutex<Arc<Document>>,
}

impl GatewayFile {
    /// Encode without creating a lock, publishing or mirroring the port.
    pub(crate) fn import_bytes(settings: GatewaySettings) -> Result<Vec<u8>, Error> {
        encode(&Document {
            version: 1,
            revision: 1,
            legacy_proxy_hash: Document::invalid_proxy_hash(&settings),
            settings,
        })
    }
    pub fn path(root: &Path) -> PathBuf {
        root.join("v2/gateway.json")
    }

    pub fn create(root: &Path, settings: GatewaySettings) -> Result<Self, Error> {
        let path = files::target(&Self::path(root))?;
        let _lock = files::lock(&path)?;
        if files::read(&path)?.is_some() {
            load(&path)?;
            return Err(Error::Exists);
        }
        let doc = Document {
            version: 1,
            revision: 1,
            legacy_proxy_hash: None,
            settings,
        };
        write(&path, None, &doc)?;
        let port = doc.settings.port;
        let file = Self::new(root, path, doc);
        file.mirror(port)?;
        Ok(file)
    }

    /// Read-only discovery for service management. Never take store locks or
    /// preserve invalid bytes during an uninstall preview.
    pub fn service_settings(root: &Path) -> Result<GatewaySettings, Error> {
        let path = Self::path(root);
        if let Some(bytes) = files::read(&path)? {
            return Ok(Document::parse(&bytes)?.settings);
        }
        // A dangling private link is not a legacy installation.
        if path.is_symlink() {
            return Err(Error::Io);
        }
        GatewaySettings::discovery(root).map_err(|_| Error::Discovery)
    }

    pub fn open(root: &Path) -> Result<Self, Error> {
        let path = files::target(&Self::path(root))?;
        let _lock = files::lock(&path)?;
        Ok(Self::new(root, path.clone(), load(&path)?.0))
    }

    fn new(root: &Path, path: PathBuf, doc: Document) -> Self {
        Self {
            path,
            public: root.join("settings.json"),
            current: Mutex::new(Arc::new(doc)),
        }
    }

    pub fn snapshot(&self) -> Arc<Document> {
        self.current.lock().unwrap().clone()
    }

    fn publish(&self, doc: Document) -> Arc<Document> {
        let next = Arc::new(doc);
        *self.current.lock().unwrap() = next.clone();
        next
    }

    pub fn reload(&self) -> Result<Arc<Document>, Error> {
        let _lock = files::lock(&self.path)?;
        Ok(self.publish(load(&self.path)?.0))
    }

    pub fn replace(
        &self,
        revision: &str,
        settings: GatewaySettings,
    ) -> Result<Arc<Document>, Error> {
        let _lock = files::lock(&self.path)?;
        let (mut doc, bytes) = load(&self.path)?;
        if doc.revision() != revision {
            return Err(Error::Conflict);
        }
        if doc.settings.proxy != settings.proxy {
            doc.legacy_proxy_hash = None;
        }
        doc.settings = settings;
        if doc.revision() != revision {
            doc.revision = doc.revision.checked_add(1).ok_or(Error::Invalid)?;
            write(&self.path, Some(&bytes), &doc)?;
        } else {
            files::save_bytes(&self.path, Some(&bytes), &bytes)?;
        }
        let result = self.publish(doc);
        self.mirror(result.settings.port)?;
        Ok(result)
    }

    /// The private commit is authoritative. Retrying a no-op replace repairs
    /// a failed port export. Do not project any other private settings.
    fn mirror(&self, port: u16) -> Result<(), Error> {
        if self.public.is_symlink() {
            return Err(Error::Discovery);
        }
        let _lock = files::lock(&self.public).map_err(|_| Error::Discovery)?;
        let previous = files::read(&self.public).map_err(|_| Error::Discovery)?;
        let mut values: BTreeMap<String, Box<RawValue>> = match &previous {
            Some(b) => {
                let json = b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(b);
                if !json.trim_ascii_start().starts_with(b"{") {
                    return Err(Error::Discovery);
                }
                serde_json::from_slice(json).map_err(|_| Error::Discovery)?
            }
            None => BTreeMap::new(),
        };
        if port == 0 && !values.contains_key("port") {
            return Ok(());
        }
        if values
            .get("port")
            .is_some_and(|p| p.get() == port.to_string())
        {
            return Ok(());
        }
        values.insert(
            "port".into(),
            serde_json::value::to_raw_value(&port).map_err(|_| Error::Discovery)?,
        );
        let bytes = serde_json::to_vec_pretty(&values).map_err(|_| Error::Discovery)?;
        files::save_bytes(&self.public, previous.as_deref(), &bytes).map_err(|_| Error::Discovery)
    }
}

fn load(path: &Path) -> Result<(Document, Vec<u8>), Error> {
    let bytes = files::read(path)?.ok_or(Error::Missing)?;
    match Document::parse(&bytes) {
        Ok(doc) => Ok((doc, bytes)),
        Err(Error::NewerVersion) => Err(Error::NewerVersion),
        Err(problem) => {
            files::keep_invalid(path, &bytes)?;
            Err(problem)
        }
    }
}

fn encode(doc: &Document) -> Result<Vec<u8>, Error> {
    doc.validate()?;
    let mut bytes = serde_json::to_vec_pretty(doc).map_err(|_| Error::Invalid)?;
    bytes.push(b'\n');
    Ok(bytes)
}
fn write(path: &Path, old: Option<&[u8]>, doc: &Document) -> Result<(), Error> {
    files::save_bytes(path, old, &encode(doc)?).map_err(Error::from)
}

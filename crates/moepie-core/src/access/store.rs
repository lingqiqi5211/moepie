//! Never authenticate from a backup. A previous revision may still contain a
//! revoked key. Only creation and insertion may start from an absent file.
use super::*;
use crate::providers::{ProviderError, store as files};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::Path};

#[derive(Deserialize)]
struct Header {
    version: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u64,
    generation: String,
    keys: Vec<Record>,
}

impl Document {
    fn empty() -> Self {
        Self {
            version: 1,
            generation: String::new(),
            keys: vec![],
        }
    }
}

pub(super) mod expiry {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        date: &Option<Timestamp>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        date.map(|t| t.to_string()).serialize(s)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Timestamp>, D::Error> {
        Option::<String>::deserialize(d)?
            .map(|s| {
                s.parse()
                    .map_err(|_| serde::de::Error::custom("invalid expiry"))
            })
            .transpose()
    }
}

pub(super) fn limits<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Limits, D::Error> {
    let raw = Vec::<Limit>::deserialize(d)?;
    let parsed =
        Limits::new(raw.iter().copied()).map_err(|_| serde::de::Error::custom("invalid limits"))?;
    if parsed.as_slice() != raw {
        return Err(serde::de::Error::custom("unnormalized limits"));
    }
    Ok(parsed)
}

fn io(e: ProviderError) -> Error {
    match e {
        ProviderError::Backup => Error::Backup,
        ProviderError::Conflict => Error::Conflict,
        _ => Error::Io,
    }
}

fn revision(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn validate(records: &[Record]) -> Result<(), Error> {
    let mut ids = HashSet::new();
    let mut secrets = HashSet::new();
    let mut sharing = false;
    for Record { key: k, secret } in records {
        if k.id.trim().is_empty()
            || !ids.insert(&k.id)
            || name(&k.name)? != k.name
            || secret.is_empty()
            || !secret.bytes().all(|b| b.is_ascii_graphic())
            || !secrets.insert(Sha256::digest(secret.as_bytes()))
            || (k.read_only && (k.lan || k.issues))
            || (k.lan && (sharing || k.browser || !k.issuer.is_empty()))
            || (k.issues && (k.browser || !k.issuer.is_empty()))
            || (!k.issuer.is_empty() && (k.expires.is_none() || k.issuer == k.id))
            || scope::clean(&k.models)? != k.models
            || scope::clean(&k.accounts)? != k.accounts
        {
            return Err(Error::Invalid("record"));
        }
        sharing |= k.lan;
    }
    Ok(())
}

fn parse(bytes: &[u8]) -> Result<Document, Error> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let invalid = |_| Error::Invalid("file");
    match serde_json::from_slice::<Header>(bytes)
        .map_err(invalid)?
        .version
    {
        1 => (),
        0 => return Err(Error::Invalid("version")),
        _ => return Err(Error::NewerVersion),
    }
    let doc: Document = serde_json::from_slice(bytes).map_err(invalid)?;
    if doc.generation.is_empty() {
        return Err(Error::Invalid("generation"));
    }
    validate(&doc.keys)?;
    Ok(doc)
}

/// Only under the file's lock.
fn load(path: &Path) -> Result<(Document, Vec<u8>), Error> {
    let bytes = files::read(path).map_err(io)?.ok_or(Error::Missing)?;
    match parse(&bytes) {
        Ok(doc) => Ok((doc, bytes)),
        Err(Error::NewerVersion) => Err(Error::NewerVersion),
        Err(e) => {
            files::keep_invalid(path, &bytes).map_err(io)?;
            Err(e)
        }
    }
}

/// For requests and lists. Takes no lock for a valid file, nor for a damaged
/// one that already has its copy.
fn load_shared(path: &Path) -> Result<(Document, Vec<u8>), Error> {
    let bytes = files::read(path).map_err(io)?.ok_or(Error::Missing)?;
    match parse(&bytes) {
        Ok(doc) => Ok((doc, bytes)),
        Err(Error::NewerVersion) => Err(Error::NewerVersion),
        Err(problem) if !files::needs_copy(path, &bytes) => Err(problem),
        Err(problem) => preserve(path, problem),
    }
}

/// Never wait here, a later read can make the copy. Read again under the lock
/// since an editor may have finished. A failed copy does not hide `problem`.
fn preserve(path: &Path, problem: Error) -> Result<(Document, Vec<u8>), Error> {
    let Ok(_lock) = files::try_lock(path) else {
        return Err(problem);
    };
    match load(path) {
        Err(Error::Backup) => Err(problem),
        result => result,
    }
}

fn encode(mut doc: Document) -> Result<Vec<u8>, Error> {
    validate(&doc.keys)?;
    doc.generation = random::<16>()?;
    let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|_| Error::Invalid("document"))?;
    bytes.push(b'\n');
    Ok(bytes)
}
fn save(path: &Path, before: Option<&[u8]>, doc: Document) -> Result<(), Error> {
    files::save_bytes(path, before, &encode(doc)?).map_err(io)
}

impl KeyStore {
    pub(crate) fn valid_import(record: &Record) -> bool {
        validate(std::slice::from_ref(record)).is_ok()
    }
    pub(crate) fn import_bytes(keys: Vec<Record>) -> Result<Vec<u8>, Error> {
        encode(Document {
            version: 1,
            generation: String::new(),
            keys,
        })
    }
    pub fn create(path: &Path) -> Result<Self, Error> {
        let path = files::target(path).map_err(io)?;
        let _lock = files::lock(&path).map_err(io)?;
        match load(&path) {
            Err(Error::Missing) => (),
            Err(e) => return Err(e),
            Ok(_) => return Err(Error::Exists),
        }
        save(&path, None, Document::empty())?;
        Ok(Self::new(path))
    }

    fn target(&self) -> Result<std::path::PathBuf, Error> {
        files::target(self.path.as_deref().ok_or(Error::Missing)?).map_err(io)
    }

    pub(super) fn read(&self) -> Result<Vec<Record>, Error> {
        let path = self.target()?;
        Ok(load_shared(&path)?.0.keys)
    }

    pub fn list(&self) -> Result<Listing, Error> {
        let path = self.target()?;
        let (doc, bytes) = load_shared(&path)?;
        Ok(Listing {
            revision: revision(&bytes),
            keys: doc.keys.iter().map(Record::listed).collect(),
        })
    }

    pub(super) fn change<T>(
        &self,
        expected: Option<&str>,
        edit: impl FnOnce(&mut Vec<Record>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.update(expected, false, edit)
    }

    pub(super) fn insert<T>(
        &self,
        edit: impl FnOnce(&mut Vec<Record>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.update(None, true, edit)
    }

    fn update<T>(
        &self,
        expected: Option<&str>,
        create: bool,
        edit: impl FnOnce(&mut Vec<Record>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let path = self.target()?;
        let _lock = files::lock(&path).map_err(io)?;
        let (mut doc, bytes) = match load(&path) {
            Ok((doc, bytes)) => (doc, Some(bytes)),
            Err(Error::Missing) if create => (Document::empty(), None),
            Err(e) => return Err(e),
        };
        if expected.is_some_and(|v| bytes.as_deref().is_none_or(|b| v != revision(b))) {
            return Err(Error::Conflict);
        }
        let before = serde_json::to_vec(&doc).map_err(|_| Error::Invalid("document"))?;
        let result = edit(&mut doc.keys)?;
        if serde_json::to_vec(&doc).map_err(|_| Error::Invalid("document"))? != before {
            save(&path, bytes.as_deref(), doc)?;
            self.edits.fetch_add(1, Ordering::Release);
        }
        Ok(result)
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/access.rs"]
mod tests;

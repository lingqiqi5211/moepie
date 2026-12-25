//! Never authenticate from a backup. A previous revision may still contain a
//! revoked key. Only explicit creation may start from an absent file.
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

fn validate(doc: &Document) -> Result<(), Error> {
    let mut ids = HashSet::new();
    let mut secrets = HashSet::new();
    let mut sharing = false;
    for Record { key: k, secret } in &doc.keys {
        if k.id.trim().is_empty()
            || !ids.insert(&k.id)
            || name(&k.name)? != k.name
            || secret.is_empty()
            || !secret.bytes().all(|b| b.is_ascii_graphic())
            || !secrets.insert(Sha256::digest(secret.as_bytes()))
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
    validate(&doc)?;
    Ok(doc)
}

fn load(path: &Path, locked: bool) -> Result<(Document, Vec<u8>), Error> {
    let bytes = files::read(path).map_err(io)?.ok_or(Error::Missing)?;
    match parse(&bytes) {
        Ok(doc) => Ok((doc, bytes)),
        Err(Error::NewerVersion) => Err(Error::NewerVersion),
        Err(e) => {
            let _lock = if locked {
                None
            } else {
                Some(files::lock(path).map_err(io)?)
            };
            files::keep_invalid(path, &bytes).map_err(io)?;
            Err(e)
        }
    }
}

fn save(path: &Path, before: Option<&[u8]>, mut doc: Document) -> Result<(), Error> {
    validate(&doc)?;
    doc.generation = random::<16>()?;
    let mut bytes = serde_json::to_vec_pretty(&doc).map_err(|_| Error::Invalid("document"))?;
    bytes.push(b'\n');
    files::save_bytes(path, before, &bytes).map_err(io)
}

impl KeyStore {
    pub fn create(path: &Path) -> Result<Self, Error> {
        let path = files::target(path).map_err(io)?;
        let _lock = files::lock(&path).map_err(io)?;
        match load(&path, true) {
            Err(Error::Missing) => (),
            Err(e) => return Err(e),
            Ok(_) => return Err(Error::Exists),
        }
        let doc = Document {
            version: 1,
            generation: String::new(),
            keys: vec![],
        };
        save(&path, None, doc)?;
        Ok(Self::new(path))
    }

    pub(super) fn read(&self) -> Result<Vec<Record>, Error> {
        let path = files::target(&self.path).map_err(io)?;
        Ok(load(&path, false)?.0.keys)
    }

    pub fn list(&self) -> Result<Listing, Error> {
        let path = files::target(&self.path).map_err(io)?;
        let (doc, bytes) = load(&path, false)?;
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
        let path = files::target(&self.path).map_err(io)?;
        let _lock = files::lock(&path).map_err(io)?;
        let (mut doc, bytes) = load(&path, true)?;
        if expected.is_some_and(|v| v != revision(&bytes)) {
            return Err(Error::Conflict);
        }
        let before = serde_json::to_vec(&doc).map_err(|_| Error::Invalid("document"))?;
        let result = edit(&mut doc.keys)?;
        if serde_json::to_vec(&doc).map_err(|_| Error::Invalid("document"))? != before {
            save(&path, Some(&bytes), doc)?;
        }
        Ok(result)
    }
}

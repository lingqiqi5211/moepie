use super::{Error, FILE_NAME, Key, Policy, Rule};
use crate::{
    access::{self, KeyStore},
    providers::{ProviderError, store as files},
};
use serde_json::value::{RawValue, to_raw_value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// Original JSON and a diagnostic for each unusable entry. Index is zero-based.
pub struct Entry {
    pub raw: Box<RawValue>,
    pub rule: Option<Rule>,
    pub problem: Option<Error>,
}
pub struct Listing {
    pub revision: String,
    pub entries: Vec<Entry>,
}
/// Keep unknown entries for inspection and repair. No I/O, including key lookup.
pub struct Migration {
    pub bytes: Vec<u8>,
    pub entries: Vec<Entry>,
}
pub fn path(root: &Path) -> PathBuf {
    root.join("v2").join(FILE_NAME)
}
fn io(err: ProviderError) -> Error {
    match err {
        ProviderError::Backup => Error::Backup,
        ProviderError::Conflict => Error::Conflict,
        _ => Error::Io,
    }
}
fn parents(root: &Path) -> Result<Vec<Key>, Error> {
    match KeyStore::new(root.join("v2").join(access::FILE_NAME)).list() {
        Ok(list) => Ok(list.keys),
        Err(access::Error::Missing) => Ok(vec![]),
        Err(_) => Err(Error::Keys),
    }
}
type Rows = Vec<Box<RawValue>>;
fn parse(bytes: &[u8]) -> Result<Rows, Error> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    serde_json::from_slice(bytes).map_err(|_| Error::Document)
}
fn encode(rows: &Rows) -> Result<Vec<u8>, Error> {
    let mut bytes = serde_json::to_vec_pretty(rows).map_err(|_| Error::Document)?;
    bytes.push(b'\n');
    Ok(bytes)
}
fn inspect(rows: Rows, keys: Result<&[Key], Error>) -> (Vec<Entry>, Vec<Policy>) {
    let mut ids = HashMap::new();
    let mut entries: Vec<_> = rows
        .into_iter()
        .map(|raw| {
            let rule = serde_json::from_str::<Rule>(raw.get()).ok();
            if let Some(r) = &rule {
                *ids.entry(r.id.clone()).or_insert(0usize) += 1;
            }
            Entry {
                raw,
                rule,
                problem: None,
            }
        })
        .collect();
    let mut active = Vec::new();
    for entry in &mut entries {
        let checked = match &entry.rule {
            None => Err(Error::Fields),
            Some(rule) if ids[&rule.id] > 1 => Err(Error::Id),
            Some(rule) => keys.clone().and_then(|k| rule.compile(k)),
        };
        match checked {
            Ok(p) => active.push(p),
            Err(err) => entry.problem = Some(err),
        }
    }
    (entries, active)
}
/// Decode the legacy array with the prospective v2 key metadata. Bad rows
/// remain inert. Invalid JSON or a non-array root is never converted to [].
pub fn validate_and_encode(bytes: &[u8], keys: &[Key]) -> Result<Migration, Error> {
    let rows = parse(bytes)?;
    let bytes = encode(&rows)?;
    let (entries, _) = inspect(rows, Ok(keys));
    Ok(Migration { bytes, entries })
}
fn revision(bytes: Option<&[u8]>) -> String {
    bytes.map_or_else(String::new, |v| format!("{:x}", Sha256::digest(v)))
}
fn read(root: &Path) -> Result<(Rows, String), Error> {
    let bytes = files::read(&path(root)).map_err(io)?;
    let rows = bytes.as_deref().map(parse).transpose()?.unwrap_or_default();
    Ok((rows, revision(bytes.as_deref())))
}
pub fn read_raw(root: &Path) -> Result<Listing, Error> {
    let (rows, revision) = read(root)?;
    let (entries, _) = inspect(rows, parents(root).as_deref().map_err(Clone::clone));
    Ok(Listing { revision, entries })
}
/// Read only usable policies, in file order. Never read a legacy root file.
pub fn rules(root: &Path) -> Result<Vec<Policy>, Error> {
    let (rows, _) = read(root)?;
    if rows.is_empty() {
        return Ok(vec![]);
    }
    Ok(inspect(rows, Ok(&parents(root)?)).1)
}
fn change<T>(
    root: &Path,
    expected: Option<&str>,
    edit: impl FnOnce(&mut Rows) -> Result<T, Error>,
) -> Result<T, Error> {
    let target = files::target(&path(root)).map_err(io)?;
    let _lock = files::lock(&target).map_err(io)?;
    let bytes = files::read(&target).map_err(io)?;
    let before = bytes.as_deref();
    if expected.is_some_and(|v| v != revision(before)) {
        return Err(Error::Conflict);
    }
    let mut rows = match before {
        None => vec![],
        Some(b) => parse(b).inspect_err(|_| {
            let _ = files::keep_invalid(&target, b);
        })?,
    };
    let result = edit(&mut rows)?;
    files::save_bytes(&target, before, &encode(&rows)?).map_err(io)?;
    Ok(result)
}
#[derive(serde::Deserialize)]
struct Id {
    id: String,
}
fn id(raw: &RawValue) -> Option<String> {
    serde_json::from_str::<Id>(raw.get())
        .ok()
        .map(|r| r.id)
        .filter(|s| !s.trim().is_empty())
}
fn put(root: &Path, rows: &mut Rows, at: usize, mut rule: Rule) -> Result<Rule, Error> {
    rule.defaults()?;
    if rows
        .iter()
        .enumerate()
        .any(|(i, r)| i != at && id(r).as_ref() == Some(&rule.id))
    {
        return Err(Error::Id);
    }
    rule.compile(&parents(root)?)?;
    let raw = to_raw_value(&rule).map_err(|_| Error::Fields)?;
    if at == rows.len() {
        rows.push(raw);
    } else {
        rows[at] = raw;
    }
    Ok(rule)
}
/// An empty id generates six random bytes encoded as twelve hex digits.
pub fn add(root: &Path, mut rule: Rule) -> Result<Rule, Error> {
    // Reject invalid input before creating a persistent lock file. `put`
    // checks the parent again after waiting for any concurrent writer.
    rule.defaults()?;
    rule.compile(&parents(root)?)?;
    change(root, None, |rows| put(root, rows, rows.len(), rule))
}
/// The revision and slot refer to the same `read_raw` result. Preserve a
/// readable id on repair unless a replacement id was explicitly supplied.
pub fn update(root: &Path, revision: &str, index: usize, mut rule: Rule) -> Result<Rule, Error> {
    change(root, Some(revision), |rows| {
        let raw = rows.get(index).ok_or(Error::NotFound)?;
        if rule.id.is_empty() {
            rule.id = id(raw).unwrap_or_default();
        }
        put(root, rows, index, rule)
    })
}
pub fn remove(root: &Path, revision: &str, index: usize) -> Result<(), Error> {
    change(root, Some(revision), |rows| {
        if index >= rows.len() {
            return Err(Error::NotFound);
        }
        rows.remove(index);
        Ok(())
    })
}

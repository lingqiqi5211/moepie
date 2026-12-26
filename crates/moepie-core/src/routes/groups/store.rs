use super::*;
use crate::providers::{ProviderError, store as files};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::{Mutex, PoisonError};

#[derive(Deserialize)]
struct Header {
    version: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document<T> {
    version: u64,
    #[serde(flatten)]
    config: T,
}
fn io(e: ProviderError) -> Error {
    match e {
        ProviderError::Backup => Error::Backup,
        ProviderError::Conflict => Error::Conflict,
        _ => Error::Io,
    }
}
fn validate(c: &Config) -> Result<(), Error> {
    let mut seen = HashSet::new();
    if c.groups
        .iter()
        .any(|g| g.id.trim().is_empty() || !seen.insert(&g.id) || g.auto || !g.matched.is_empty())
    {
        return Err(Error::Invalid("group records"));
    }
    Ok(())
}
fn parse(bytes: &[u8]) -> Result<Config, Error> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let bad = Error::Invalid("group file");
    match serde_json::from_slice::<Header>(bytes)
        .map_err(|_| bad.clone())?
        .version
    {
        1 => {}
        0 => return Err(bad),
        _ => return Err(Error::NewerVersion),
    }
    let doc: Document<Config> = serde_json::from_slice(bytes).map_err(|_| bad.clone())?;
    if doc.config.groups.iter().any(|g| {
        g.unknown_fields
            || g.rules
                .iter()
                .any(|r| r.unknown_fields || r.time.as_ref().is_some_and(|w| w.unknown_fields))
    }) {
        return Err(bad);
    }
    validate(&doc.config)?;
    Ok(doc.config)
}
fn load(path: &Path) -> Result<(Config, Vec<u8>), Error> {
    let bytes = files::read(path).map_err(io)?.ok_or(Error::Missing)?;
    match parse(&bytes) {
        Ok(c) => Ok((c, bytes)),
        Err(Error::NewerVersion) => Err(Error::NewerVersion),
        Err(e) => {
            files::keep_invalid(path, &bytes).map_err(io)?;
            Err(e)
        }
    }
}
fn encode(c: &mut Config) -> Result<Vec<u8>, Error> {
    validate(c)?;
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|_| Error::Io)?;
    c.generation = format!("{:032x}", u128::from_be_bytes(nonce));
    let mut bytes = serde_json::to_vec_pretty(&Document {
        version: 1,
        config: c,
    })
    .map_err(|_| Error::Invalid("group JSON"))?;
    bytes.push(b'\n');
    Ok(bytes)
}
fn write(path: &Path, prev: Option<&[u8]>, c: &mut Config) -> Result<(), Error> {
    files::save_bytes(path, prev, &encode(c)?).map_err(io)
}
impl GroupFile {
    pub(crate) fn import_bytes(mut config: Config) -> Result<Vec<u8>, Error> {
        encode(&mut config)
    }
    pub fn create(path: &Path) -> Result<Self, Error> {
        let path = files::target(path).map_err(io)?;
        let _lock = files::lock(&path).map_err(io)?;
        if files::read(&path).map_err(io)?.is_some() {
            load(&path)?;
            return Err(Error::Exists);
        }
        let mut c = Config::default();
        write(&path, None, &mut c)?;
        Ok(Self {
            path,
            current: Mutex::new(Arc::new(c)),
        })
    }
    pub fn open(path: &Path) -> Result<Self, Error> {
        let path = files::target(path).map_err(io)?;
        let _lock = files::lock(&path).map_err(io)?;
        let (c, _) = load(&path)?;
        Ok(Self {
            path,
            current: Mutex::new(Arc::new(c)),
        })
    }
    pub fn snapshot(&self) -> Arc<Config> {
        self.current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
    fn publish(&self, c: Config) -> Arc<Config> {
        let c = Arc::new(c);
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = c.clone();
        c
    }
    pub fn reload(&self) -> Result<Arc<Config>, Error> {
        let _lock = files::lock(&self.path).map_err(io)?;
        Ok(self.publish(load(&self.path)?.0))
    }
    /// Commit a checked edit against the original snapshot revision under the file lock.
    pub fn replace(&self, revision: &str, mut next: Config) -> Result<Arc<Config>, Error> {
        let _lock = files::lock(&self.path).map_err(io)?;
        let (current, bytes) = load(&self.path)?;
        if current.revision() != revision {
            return Err(Error::Conflict);
        }
        next.generation.clone_from(&current.generation);
        if next.revision() == revision {
            files::save_bytes(&self.path, Some(&bytes), &bytes).map_err(io)?;
            return Ok(self.publish(current));
        }
        write(&self.path, Some(&bytes), &mut next)?;
        Ok(self.publish(next))
    }
}
impl Config {
    pub fn revision(&self) -> String {
        let bytes = serde_json::to_vec(self).expect("group configuration is JSON");
        format!("{:x}", Sha256::digest(bytes))
    }
}

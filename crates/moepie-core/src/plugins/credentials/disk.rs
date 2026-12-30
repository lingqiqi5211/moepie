mod json;

use std::{
    borrow::Cow,
    fs::{self, Metadata},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use super::{Change, Kind, Receipt, Status, Step, progress};
use crate::{
    fs_store::{self, FileLock},
    plugins::rpc::AuthVersion,
};
use json::Object;

const AUTH: &str = "plugin-auth.json";
const BACKUP: &str = "plugin-auth.json.bak";
const LOCK: &str = "plugin-auth.json.commit.lock";
const LEGACY: &str = "plugin-auth.json.lock";

pub(in crate::plugins) struct Guard {
    root: PathBuf,
    lock: FileLock,
}

pub(in crate::plugins) fn try_lock(root: &Path) -> Result<Guard, Status> {
    no_legacy_marker(root)?;
    let lock = FileLock::try_take_system(&root.join(LOCK)).map_err(lock_status)?;
    super::reject_legacy(root)?;
    let guard = Guard {
        root: root.to_owned(),
        lock,
    };
    guard.verify()?;
    Ok(guard)
}

fn lock_status(error: io::Error) -> Status {
    match error.kind() {
        ErrorKind::Unsupported => Status::Unsupported,
        ErrorKind::TimedOut | ErrorKind::WouldBlock => Status::Busy,
        _ if sharing_violation(&error) => Status::Busy,
        _ => Status::Failed,
    }
}

fn sharing_violation(error: &io::Error) -> bool {
    cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33))
}

fn no_legacy_marker(root: &Path) -> Result<(), Status> {
    match fs::symlink_metadata(root.join(LEGACY)) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) if sharing_violation(&error) => Err(Status::Legacy),
        Err(_) => Err(Status::Failed),
        Ok(_) => Err(Status::Legacy),
    }
}

impl Guard {
    pub(in crate::plugins) fn verify(&self) -> Result<(), Status> {
        self.lock
            .verify_system(&self.root.join(LOCK))
            .map_err(|error| {
                if error.kind() == ErrorKind::Unsupported {
                    Status::Unsupported
                } else {
                    Status::Failed
                }
            })?;
        no_legacy_marker(&self.root)
    }

    pub(in crate::plugins) fn matches_version(&self, version: &AuthVersion) -> bool {
        fs_store::regular_metadata(&self.root.join(AUTH))
            .ok()
            .flatten()
            .and_then(|meta| file_version(&meta))
            .is_some_and(|current| current == *version)
    }
}

pub(super) fn commit(
    guard: &Guard,
    kind: Kind,
    change: &Change,
    claim: impl FnOnce() -> Result<(), Status>,
) -> Result<Receipt, Status> {
    let body = validate(kind, change)?;
    let root = &guard.root;
    let path = root.join(AUTH);
    let primary = fs_store::read_regular(&path).map_err(|_| Status::Failed)?;
    let backup;
    let (rows, healthy) = match primary.as_ref() {
        None => (Object::empty(), true), // Deliberate deletion supersedes a backup.
        Some((bytes, _)) => match Object::parse(bytes) {
            Some(rows) => (rows, true),
            None => {
                (backup, _) = fs_store::read_regular(&root.join(BACKUP))
                    .map_err(|_| Status::Failed)?
                    .ok_or(Status::Failed)?;
                (Object::parse(&backup).ok_or(Status::Failed)?, false)
            }
        },
    };
    progress(root, Step::Read);

    compare(&rows, change)?;
    let previous = primary
        .as_ref()
        .filter(|_| healthy)
        .and_then(|(_, meta)| file_version(meta));
    if kind == Kind::Late {
        rotation(change, previous.as_ref())?;
    }
    let unchanged =
        healthy && change.expected.len() == 1 && json::same_slot(rows.get(&change.key), body);
    let contents = if kind == Kind::Check || (unchanged && !change.reconnect) {
        None
    } else if unchanged {
        // A same-value re-login advances the authorization version with the
        // exact same primary bytes and leaves the previous backup in place.
        let (old, _) = primary.as_ref().ok_or(Status::Failed)?;
        Some(Cow::Borrowed(old.as_slice()))
    } else {
        Some(Cow::Owned(rows.edited(&change.key, body, |key| {
            std::str::from_utf8(key).is_ok_and(|key| change.expected.contains_key(key))
        })))
    };
    markers(root, change)?;
    guard.verify()?;
    if let Some(observed) = &change.observed
        && !guard.matches_version(observed)
    {
        return Err(Status::Changed);
    }
    claim()?;
    let Some(contents) = contents else {
        return Ok(Receipt {
            version: previous.clone(),
            previous,
        });
    };

    let modified_after = primary
        .as_ref()
        .map(|(_, meta)| meta.modified())
        .transpose()
        .map_err(|_| Status::Failed)?;
    if !unchanged && let Some((old, _)) = &primary {
        preserve(guard, healthy, old)?;
    }
    progress(root, Step::Replace);
    guard.verify()?;
    fs_store::replace_private(&path, &contents, modified_after).map_err(|_| Status::Failed)?;
    let meta = fs_store::regular_metadata(&path)
        .map_err(|_| Status::Unknown)?
        .ok_or(Status::Unknown)?;
    if meta.len() != contents.len() as u64
        || modified_after.is_some_and(|old| !meta.modified().is_ok_and(|next| next > old))
    {
        return Err(Status::Unknown);
    }
    let version = Some(file_version(&meta).ok_or(Status::Unknown)?);
    Ok(Receipt { previous, version })
}

fn validate(kind: Kind, change: &Change) -> Result<Option<&RawValue>, Status> {
    if change.key.is_empty()
        || !change.expected.contains_key(&change.key)
        || (!matches!(kind, Kind::Login | Kind::Check) && change.expected.len() != 1)
        || change
            .markers
            .keys()
            .any(|key| !change.expected.contains_key(key))
        || (change.reconnect && kind != Kind::Login)
        || (change.observed.is_some() != (kind == Kind::Late))
        || (kind == Kind::Renew && !change.markers.contains_key(&change.key))
    {
        return Err(Status::Failed);
    }
    match (kind, change.body.as_deref()) {
        (Kind::Logout | Kind::Check | Kind::Set, None) => Ok(None),
        (Kind::Login | Kind::Set | Kind::Late | Kind::Renew, Some(text)) => {
            Ok(Some(json::raw(text).ok_or(Status::Failed)?))
        }
        _ => Err(Status::Failed),
    }
}

// Compare the original selection to the lock-protected file, including a
// same-byte login. A late change cannot create, remove or downgrade a seat.
fn rotation(change: &Change, previous: Option<&AuthVersion>) -> Result<(), Status> {
    use serde_json::Value;
    let decode = |text: Option<&str>| -> Result<Value, Status> {
        serde_json::from_str(text.ok_or(Status::Changed)?).map_err(|_| Status::Changed)
    };
    if previous.is_none() || previous != change.observed.as_ref() {
        return Err(Status::Changed);
    }
    let prior = decode(change.expected[&change.key].as_deref())?;
    let next = decode(change.body.as_deref())?;
    if prior["type"] != "oauth"
        || next["type"] != "oauth"
        || [
            "__moepieSeat",
            "__moepiePackage",
            "accountId",
            "email",
            "uid",
        ]
        .iter()
        .any(|k| prior.get(*k) != next.get(*k))
        || ["accountId", "email", "uid"]
            .iter()
            .any(|k| prior["metadata"].get(*k) != next["metadata"].get(*k))
    {
        return Err(Status::Changed);
    }
    let mut changed = false;
    for field in ["access", "refresh"] {
        let present = |v: &Value| v[field].as_str().is_some_and(|s| !s.trim().is_empty());
        if present(&prior) && !present(&next) {
            return Err(Status::Changed);
        }
        changed |= present(&next) && prior[field] != next[field];
    }
    changed.then_some(()).ok_or(Status::Changed)
}

fn compare(rows: &Object<'_>, change: &Change) -> Result<(), Status> {
    for (key, expected) in &change.expected {
        let expected = expected
            .as_deref()
            .map(|text| json::raw(text).ok_or(Status::Failed))
            .transpose()?;
        if !json::same_slot(rows.get(key), expected) {
            return Err(Status::Changed);
        }
    }
    Ok(())
}

fn markers(root: &Path, change: &Change) -> Result<(), Status> {
    for (key, expected) in &change.markers {
        let path = marker_path(root, key);
        let meta = fs_store::regular_metadata(&path)
            .map_err(|_| Status::Failed)?
            .ok_or(Status::Changed)?;
        if expected.is_empty() || meta.len() != expected.len() as u64 {
            return Err(Status::Changed);
        }
        let actual = fs_store::read_regular(&path)
            .map_err(|error| match error.kind() {
                ErrorKind::NotFound => Status::Changed,
                _ => Status::Failed,
            })?
            .ok_or(Status::Changed)?
            .0;
        if actual != expected.as_bytes() {
            return Err(Status::Changed);
        }
    }
    Ok(())
}

fn marker_path(root: &Path, slot: &str) -> PathBuf {
    let digest = format!("{:x}", Sha256::digest(slot.as_bytes()));
    root.join(format!("{AUTH}.renew-{}.lock", &digest[..16]))
}

fn preserve(guard: &Guard, healthy: bool, bytes: &[u8]) -> Result<(), Status> {
    let name = if healthy {
        BACKUP.to_owned()
    } else {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| Status::Failed)?;
        format!("{AUTH}.bad-{:032x}", u128::from_be_bytes(random))
    };
    progress(&guard.root, Step::Backup);
    guard.verify()?;
    fs_store::replace_private(&guard.root.join(name), bytes, None).map_err(|_| Status::Failed)
}

fn nanos(time: io::Result<SystemTime>) -> Option<u128> {
    let nanos = time.ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    (nanos > 0).then_some(nanos)
}

fn file_version(file: &Metadata) -> Option<AuthVersion> {
    #[cfg(unix)]
    let (created, inode) = {
        use std::os::unix::fs::MetadataExt;
        (
            None,
            Some((file.ino() != 0).then(|| file.ino().to_string())?),
        )
    };
    #[cfg(windows)]
    let (created, inode) = (Some(nanos(file.created())?.to_string()), None);
    Some(AuthVersion {
        size: file.len(),
        modified: nanos(file.modified())?.to_string(),
        created,
        inode,
    })
}

#[cfg(test)]
#[path = "../../../../../tests/unit-rust/src/private/auth_disk.rs"]
mod tests;

//! A Google Cloud project is a private, per-login preference shared by the
//! Gemini and legacy Antigravity accounts. AI Code does not send a project.
use super::{Error, SavedLogin, StoredSource, antigravity, disk::Disk, gemini};
use crate::{clock::Clock, providers::JsonFields};
use std::{path::Path, sync::Arc};

pub fn saved(row: &SavedLogin, fallback: &str) -> Result<String, Error> {
    let record: JsonFields =
        serde_json::from_str(row.record.get()).map_err(|_| Error::InvalidData)?;
    let explicit = record
        .get("project")
        .map(|raw| serde_json::from_str::<Option<String>>(raw.get()))
        .transpose()
        .map_err(|_| Error::InvalidData)?
        .flatten();
    Ok(explicit
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback)
        .trim()
        .into())
}

/// Check out the actual row selected by the existing `accounts project` CLI.
/// Resolve within the agent only, then bind the edit to this exact record.
pub struct Edit {
    disk: Disk,
    row: SavedLogin,
}

impl Edit {
    pub fn open(
        root: &Path,
        clock: Arc<dyn Clock>,
        agent: &str,
        user: &str,
    ) -> Result<Self, Error> {
        let user = user.trim();
        if !matches!(agent, gemini::ID | antigravity::ID) || user.is_empty() {
            return Err(Error::InvalidSetting);
        }
        let disk = Disk::new(root, clock);
        if disk.disabled()? {
            return Err(Error::DiscoveryOff);
        }
        let file = disk.current()?;
        let source = StoredSource(agent.into());
        let row = find(&file.rows, &source, user)?;
        Ok(Self { disk, row })
    }

    pub fn set(self, value: &str) -> Result<(), Error> {
        let value = value.trim();
        if value.len() > 256 || value.contains(char::is_control) {
            return Err(Error::InvalidSetting);
        }
        let _lock = self.disk.lock()?;
        if self.disk.disabled()? {
            return Err(Error::DiscoveryOff);
        }
        let mut file = self.disk.current()?;
        let agent = &self.row.login.agent;
        let source = StoredSource(agent.clone());
        let current = find(&file.rows, &source, &self.row.login.user).map_err(|err| {
            if err == Error::NotFound {
                Error::Conflict
            } else {
                err
            }
        })?;
        if current.login.key != self.row.login.key || current.record.get() != self.row.record.get()
        {
            return Err(Error::Conflict);
        }
        let index = file.rows.checked(&source, &self.row)?;
        file.rows.0[index].set_google_project(value)?;
        let original = file.bytes.as_deref().ok_or(Error::Conflict)?;
        let bytes = file.rows.encode_rotation(original, agent, &self.row)?;
        if bytes == original {
            return Ok(());
        }
        self.disk.commit(&file, &bytes)
    }
}

fn find(
    rows: &super::records::Records,
    source: &StoredSource,
    user: &str,
) -> Result<SavedLogin, Error> {
    let mut matches = super::records::source_rows(rows, source)?
        .into_iter()
        .filter(|row| row.login.user.trim().eq_ignore_ascii_case(user));
    let row = matches.next().ok_or(Error::NotFound)?;
    if matches.next().is_some() {
        return Err(Error::Conflict);
    }
    if row.hidden {
        return Err(Error::NotFound);
    }
    Ok(row)
}

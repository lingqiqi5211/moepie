use super::*;
use crate::accounts::disk::Loaded;

#[derive(Default)]
pub(in crate::accounts::codex) struct Bookmarks {
    pub(in crate::accounts::codex) present: bool,
    pub(super) homes: HashMap<PathBuf, Vec<String>>,
}
impl Bookmarks {
    pub(in crate::accounts::codex) fn load(root: &Path) -> Self {
        match Disk::new(root, Arc::new(SystemClock)).load() {
            Ok(file) => Self::from_loaded(&file),
            Err(_) => Self::default(),
        }
    }

    pub(super) fn from_loaded(file: &Loaded) -> Self {
        let mut bookmarks = Self::default();
        for row in file.rows.0.iter().filter(|row| row.agent() == ID) {
            let Ok(saved) = row.saved(ID) else { continue };
            let Ok(record) = Record::read(&saved) else {
                continue;
            };
            if record.auth().is_err() {
                continue;
            }
            bookmarks.present |= row.visible();
            if file.damaged.is_none()
                && !record.access_only.unwrap_or(false)
                && let Some(path) = record.home.map(PathBuf::from).filter(|p| p.is_absolute())
            {
                bookmarks
                    .homes
                    .entry(path)
                    .or_default()
                    .push(saved.login.key.id);
            }
        }
        bookmarks
    }

    // Keep only a checked edit's former hint for this comparison. The caller
    // still scans the current directory set and rechecks the empty item.
    pub(super) fn retain_previous_home<'a>(
        &mut self,
        before: &'a Capture,
        key: &AccountKey,
    ) -> Option<&'a Path> {
        let path = before.empty_bookmark_homes.get(&key.id)?;
        let ids = self.homes.entry(path.clone()).or_default();
        if ids.contains(&key.id) {
            return None;
        }
        ids.push(key.id.clone());
        Some(path)
    }
}

pub(in crate::accounts::codex) enum CommittedBookmark<'a> {
    Outgoing(&'a SavedLogin),
    Updated {
        key: &'a AccountKey,
        home: Option<&'a Path>,
    },
}
impl CommittedBookmark<'_> {
    pub(super) fn key(&self) -> &AccountKey {
        match self {
            Self::Outgoing(saved) => &saved.login.key,
            Self::Updated { key, .. } => key,
        }
    }

    pub(super) fn check(&self, file: &Loaded, written: Option<&Entry>) -> Result<(), Error> {
        let rows = file
            .rows
            .0
            .iter()
            .filter(|r| r.agent() == ID)
            .map(|r| r.saved(ID))
            .collect::<Result<Vec<_>, _>>()?;
        let current = operations::stored_target(&rows, self.key()).map_err(|_| Error::Conflict)?;
        let matches = match self {
            Self::Outgoing(expected) => current.record.get() == expected.record.get(),
            Self::Updated { home, .. } => {
                let entry = written.ok_or(Error::Conflict)?;
                let record = Record::read(current)?;
                let auth = entry.auth()?.ok_or(Error::Conflict)?;
                same_credentials(&record.auth()?, &auth)
                    && record
                        .home
                        .as_deref()
                        .filter(|p| !p.is_empty())
                        .map(Path::new)
                        == *home
            }
        };
        if !matches {
            return Err(Error::Conflict);
        }
        Ok(())
    }
}

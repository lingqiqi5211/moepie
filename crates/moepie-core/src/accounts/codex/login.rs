//! Local sign-in is prepared before the challenge and rechecked after consent.
use super::*;
use crate::logins::{Connection, Receipt, Ticket, nonce, rotation_lock};
use serde_json::value::to_raw_value;
use std::time::Duration;

pub struct Pending {
    local: Codex,
    root: PathBuf,
    before: Capture,
}
impl Codex {
    pub fn begin(&self, root: &Path, now: Timestamp) -> Result<Pending, Error> {
        Ok(Pending {
            local: self.clone(),
            root: root.into(),
            before: self.capture(root, now, true)?,
        })
    }
}
impl Capture {
    pub(super) fn was_removed(&self, index: usize, mark: &str) -> bool {
        index != 0
            && self
                .removed
                .get(&self.entries[index].path)
                .is_some_and(|old| old == mark)
    }

    pub(super) fn holder(&self, seat: &str) -> Result<Option<usize>, Error> {
        let mut found = None;
        for (i, entry) in self.entries.iter().enumerate() {
            if let Some(auth) = entry.auth()?
                && auth.seat == seat
                && !self.was_removed(i, &auth.hash())
                && found.is_none()
            {
                found = Some(i)
            }
        }
        Ok(found)
    }
}

/// Keep recoverable private bytes whenever two independent stores must change.
/// Failure to remove the copy is reported rather than silently leaving secrets.
pub(super) struct Recovery(PathBuf);
impl Recovery {
    pub fn save(root: &Path, data: &[u8]) -> Result<Self, Error> {
        let path = root.join(format!("codex-recovery-{}.json", nonce()?));
        fs_store::write_atomic(&path, data, Access::Private).map_err(|_| Error::Storage)?;
        Ok(Self(path))
    }
    pub fn clear(self) -> Result<(), Error> {
        std::fs::remove_file(self.0).map_err(|_| Error::Recovery)
    }
}
impl Pending {
    pub fn commit(
        self,
        mut ticket: Ticket,
        mut connection: Connection,
        now: Timestamp,
        claim: impl FnOnce() -> bool,
    ) -> Result<Receipt, Error> {
        let _rotation = rotation_lock(&self.root, Duration::from_secs(60))?;
        let bytes = connection
            .fields
            .get("auth")
            .ok_or(Error::Refused)?
            .get()
            .as_bytes()
            .to_vec();
        let auth = Auth::parse(&bytes)?;
        if auth.seat != connection.seat {
            return Err(Error::Conflict);
        }
        self.before.verify_ownership()?;
        let holder = self.before.holder(&auth.seat)?;
        let target = holder.or_else(|| self.before.entries[0].bytes.is_none().then_some(0));
        if target.is_some_and(|i| !self.before.entries[i].writable()) {
            return Err(Error::Unavailable);
        }
        if let Some(i) = target
            && i != 0
        {
            connection.fields.insert(
                "home".into(),
                to_raw_value(&self.before.entries[i].path).map_err(|_| Error::Storage)?,
            );
        }
        let local = View::capture(&self.before);
        ticket.claim_codex(&connection, now, (target == Some(0), local), claim)?;
        if self.local.capture(&self.root, now, true)? != self.before {
            return Err(Error::Conflict);
        }
        let Some(index) = target else {
            return ticket.commit(connection, now, saved_seat, || true);
        };
        let old = &self.before.entries[index];
        let backup = Recovery::save(&self.root, &bytes)?;
        let written = match self.local.replace(old, Some(&bytes), now) {
            Ok(written) => written,
            Err(e) => {
                if self
                    .local
                    .capture(&self.root, now, true)
                    .is_ok_and(|current| current == self.before)
                {
                    backup.clear()?;
                    return Err(e);
                }
                return Err(Error::Recovery);
            }
        };
        let committed = ticket.commit(connection, now, saved_seat, || true);
        if let Ok(receipt) = &committed {
            storage::mark(&self.root, storage::GONE, &old.path, None)
                .map_err(|_| Error::Recovery)?;
            storage::mark(&self.root, storage::REMOVED, &old.path, None)
                .map_err(|_| Error::Recovery)?;
            self.local
                .finish_write(
                    written,
                    (&self.root, &self.before),
                    now,
                    Some(storage::CommittedBookmark::Updated {
                        key: &receipt.key,
                        home: (index != 0).then_some(old.path.as_path()),
                    }),
                )
                .map_err(|_| Error::Recovery)?;
        } else {
            // Never restore over an external change. Only the exact write we
            // just observed is eligible for compensation.
            Codex::allowed(&self.root).map_err(|_| Error::Recovery)?;
            self.local
                .undo(&written, old, now)
                .map_err(|_| Error::Recovery)?;
        }
        backup.clear()?;
        committed
    }
}

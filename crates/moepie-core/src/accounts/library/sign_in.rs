use super::*;
use crate::accounts::SignInEdit;

impl Library {
    /// Interactive sign-in checks the final seat against the rows read under
    /// this lock. `claim` must atomically win against cancellation, without IO.
    pub(crate) fn sign_in(
        &self,
        provider: &str,
        now: Timestamp,
        prepare: impl FnOnce(&str, &[SavedLogin]) -> Result<SignInEdit, Error>,
        claim: impl FnOnce() -> Result<(), Error>,
    ) -> Result<AccountKey, Error> {
        let source = self.source(provider)?;
        self.write_checked(
            now,
            (None, Some(source.agent())),
            |rows| {
                let saved = source_rows(rows, source.as_ref())?;
                let edit = prepare(source.agent(), &saved)?;
                if let Some((i, record)) = &edit.rename {
                    let previous = saved.get(*i).ok_or(Error::Conflict)?;
                    rows.replace(
                        source.as_ref(),
                        &[Replacement {
                            previous: Some(previous),
                            record,
                            state: None,
                        }],
                    )?;
                }
                let previous = edit
                    .existing
                    .map(|i| saved.get(i).ok_or(Error::Conflict))
                    .transpose()?;
                let item = Replacement {
                    previous,
                    record: &edit.record,
                    state: None,
                };
                let key = rows
                    .replace(source.as_ref(), &[item])?
                    .pop()
                    .ok_or(Error::Conflict)?;
                let i = rows.index(source.agent(), &key.id)?;
                rows.0[i].signed_in()?;
                Ok(key)
            },
            claim,
        )
    }

    pub(crate) fn sign_in_root(&self) -> &Path {
        &self.disk.root
    }

    /// Capture a single source including hidden seats, which must not be
    /// overwritten by a new connection with the same name.
    pub(crate) fn sign_in_rows(&self, provider: &str) -> Result<Vec<SavedLogin>, Error> {
        let source = self.source(provider)?;
        let _writer = locked(&self.writers);
        self.check()?;
        let _lock = self.disk.lock()?;
        self.check()?;
        let file = self.disk.current()?;
        source_rows(&file.rows, source.as_ref())
    }
}

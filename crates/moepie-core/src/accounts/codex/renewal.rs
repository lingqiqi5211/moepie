//! The rotation coordinator owns exclusion. This checkout owns the exact
//! source and generation consumed by one network exchange.
use super::super::Replacement;
use super::*;
use serde_json::{json, value::to_raw_value};

pub struct Checkout {
    pub auth: Auth,
    pub access_only: bool,
    pub user: String,
    before: Capture,
    held: Option<usize>,
    saved: Option<SavedLogin>,
    key: AccountKey,
}
impl Codex {
    pub fn checkout(
        &self,
        db: &Arc<Library>,
        key: &AccountKey,
        now: Timestamp,
    ) -> Result<Checkout, Error> {
        if key.provider != ID {
            return Err(Error::Missing);
        }
        let before = self.capture(db.sign_in_root(), now, true)?;
        let saved = match db.saved(ID)?.get(key) {
            Ok(r) => Some(r),
            Err(AccountError::NotFound) => None,
            Err(e) => return Err(e.into()),
        };
        let (auth, user, only, held) = if let Some(row) = &saved {
            let record = Record::read(row)?;
            if row.hidden
                || row.login.lapsed.is_some()
                || record.held.unwrap_or(false)
                || record.refused.as_ref().is_some_and(|v| !v.is_empty())
            {
                return Err(Error::Refused);
            }
            let auth = record.auth()?;
            let only = record.access_only.unwrap_or(false);
            let held = before.holder(&auth.seat)?;
            if only && held.is_some()
                || held.is_none() && record.home.is_some_and(|s| !s.is_empty())
            {
                return Err(Error::Conflict);
            }
            (auth, row.login.user.clone(), only, held)
        } else {
            let mut found = None;
            for (i, entry) in before.entries.iter().enumerate() {
                if let Some(auth) = entry.auth()?
                    && projection::local_id(&auth.seat) == key.id
                    && !before.was_removed(i, &auth.hash())
                {
                    let rows = db.sign_in_rows(ID)?;
                    if operations::unique(&rows, &auth.seat)?.is_some() {
                        return Err(Error::Conflict);
                    }
                    let user = View::capture(&before).name(&rows, &auth.seat, &auth.user)?;
                    found = Some((auth, user, false, Some(i)));
                    break;
                }
            }
            found.ok_or(Error::Missing)?
        };
        legacy::checked(db.sign_in_root(), &user)?;
        let auth = if let Some(i) = held {
            let entry = &before.entries[i];
            if entry.target == storage::Target::Invalid {
                return Err(Error::Unavailable);
            }
            let local = entry.auth()?.ok_or(Error::Conflict)?;
            if before.gone.get(&entry.path) == Some(&local.hash()) {
                return Err(Error::Refused);
            }
            local
        } else {
            auth
        };
        if only && auth.expires.is_some_and(|at| at <= now) {
            return Err(Error::Expired);
        }
        Ok(Checkout {
            auth,
            user,
            access_only: only,
            before,
            held,
            saved,
            key: key.clone(),
        })
    }
    /// Called under Renewals' rotation lock, after the host has reloaded.
    pub fn rotation(
        &self,
        db: &Arc<Library>,
        key: &AccountKey,
        now: Timestamp,
    ) -> Result<Checkout, Error> {
        let mut out = self.checkout(db, key, now)?;
        out.check_rotation()?;
        if out.saved.is_none() {
            self.remember_local(db, key, &out.before, now)?;
            out = self.checkout(db, key, now)?;
            out.check_rotation()?;
        }
        if out.saved.is_none() {
            return Err(Error::Conflict);
        }
        Ok(out)
    }
}
impl Checkout {
    fn check_rotation(&self) -> Result<(), Error> {
        if self.access_only || self.auth.refresh().is_none() {
            return Err(Error::Refused);
        }
        self.before.verify_ownership()?;
        if self
            .held
            .is_some_and(|i| !self.before.entries[i].writable())
        {
            return Err(Error::Unavailable);
        }
        Ok(())
    }

    fn validate(
        &self,
        local: &Codex,
        db: &Arc<Library>,
        now: Timestamp,
    ) -> Result<SavedLogin, Error> {
        if self.access_only || local.capture(db.sign_in_root(), now, true)? != self.before {
            return Err(Error::Conflict);
        }
        let old = self.saved.as_ref().ok_or(Error::Missing)?;
        let current = db.saved(ID)?.get(&self.key)?;
        let both_primary = old.generation.as_ref().is_some_and(|g| g.primary())
            && current.generation.as_ref().is_some_and(|g| g.primary());
        if (old.generation != current.generation && !both_primary)
            || current.record.get() != old.record.get()
            || saved_seat(&current)? != self.auth.seat
        {
            return Err(Error::Conflict);
        }
        Ok(current)
    }
    pub fn refused(&self, local: &Codex, db: &Arc<Library>, now: Timestamp) -> Result<(), Error> {
        let current = self.validate(local, db, now)?;
        if let Some(i) = self.held {
            return storage::mark(
                db.sign_in_root(),
                storage::GONE,
                &self.before.entries[i].path,
                Some(self.auth.hash()),
            );
        }
        let patch = to_raw_value(&json!({"lapsed":"Sign in again"})).map_err(|_| Error::Storage)?;
        db.saved(ID)?.save(
            &[Replacement {
                previous: Some(&current),
                record: &patch,
                state: None,
            }],
            now,
        )?;
        Ok(())
    }
    pub fn persist(
        &self,
        local: &Codex,
        db: &Arc<Library>,
        next: &Auth,
        now: Timestamp,
    ) -> Result<(), Error> {
        self.persist_after((local, db), next, now, || Ok(db.clone()))
    }
    pub fn persist_after(
        &self,
        (local, db): (&Codex, &Arc<Library>),
        next: &Auth,
        now: Timestamp,
        repin: impl FnOnce() -> Result<Arc<Library>, Error>,
    ) -> Result<(), Error> {
        if self.auth.seat != next.seat || self.access_only {
            return Err(Error::Conflict);
        }
        let auth = next.record()?;
        let bytes = auth.get().as_bytes();
        let backup = login::Recovery::save(db.sign_in_root(), bytes)?;
        let fresh = repin().map_err(|_| Error::Recovery)?;
        if fresh.sign_in_root() != db.sign_in_root() {
            return Err(Error::Recovery);
        }
        let current = self
            .validate(local, &fresh, now)
            .map_err(|_| Error::Recovery)?;
        let written = self
            .held
            .map(|i| local.write_to(&self.before.entries[i], Some(bytes), now, true))
            .transpose()
            .map_err(|_| Error::Recovery)?;
        // A spent refresh token must never be restored. A later bookmark
        // failure leaves the current local generation and a private copy.
        let retiring_home = written.as_ref().and_then(|w| w.retiring_home(&self.before));
        match retiring_home {
            Some(home) => fresh.renew_codex_home(&current, (&auth, Some(&next.plan)), home, now),
            None => fresh
                .saved(ID)
                .and_then(|h| h.renew(&current, &auth, Some(&next.plan), now)),
        }
        .map_err(|_| Error::Recovery)?;
        if let Some(written) = written {
            let record = Record::read(&current).map_err(|_| Error::Recovery)?;
            let home = written
                .retiring_home(&self.before)
                .map(Path::to_path_buf)
                .or_else(|| record.home.filter(|p| !p.is_empty()).map(PathBuf::from));
            let bookmark = storage::CommittedBookmark::Updated {
                key: &self.key,
                home: home.as_deref(),
            };
            local
                .finish_write(
                    written,
                    (fresh.sign_in_root(), &self.before),
                    now,
                    Some(bookmark),
                )
                .map_err(|_| Error::Recovery)?;
        }
        backup.clear()
    }
}
pub fn renewable(row: &SavedLogin) -> Result<Auth, Error> {
    let record = Record::read(row)?;
    if row.hidden
        || row.login.lapsed.is_some()
        || record.access_only.unwrap_or(false)
        || record.held.unwrap_or(false)
        || record.refused.as_ref().is_some_and(|v| !v.is_empty())
    {
        return Err(Error::Refused);
    }
    let auth = record.auth()?;
    auth.refresh().ok_or(Error::Refused)?;
    Ok(auth)
}

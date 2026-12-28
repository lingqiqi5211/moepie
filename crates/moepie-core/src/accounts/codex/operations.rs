//! All local mutations serialize with the single cross-process rotation lock.
use super::super::{LoginState, Replacement};
use super::*;
use crate::logins::{Observed, rotation_lock};
use serde_json::{json, value::to_raw_value};
use std::time::Duration;

pub(super) fn unique<'a>(
    rows: &'a [SavedLogin],
    seat: &str,
) -> Result<Option<&'a SavedLogin>, Error> {
    let mut found = None;
    for row in rows {
        if saved_seat(row)? == seat && found.replace(row).is_some() {
            return Err(Error::Conflict);
        }
    }
    Ok(found)
}
fn lock(db: &Library) -> Result<fs_store::FileLock, Error> {
    rotation_lock(db.sign_in_root(), Duration::from_secs(60))
}
fn raw(v: serde_json::Value) -> Result<Box<RawValue>, Error> {
    to_raw_value(&v).map_err(|_| Error::Storage)
}
fn usable(row: &SavedLogin) -> Result<Auth, Error> {
    let record = Record::read(row)?;
    if row.hidden
        || row.login.lapsed.is_some()
        || record.held.unwrap_or(false)
        || record.access_only.unwrap_or(false)
        || record.refused.as_ref().is_some_and(|s| !s.is_empty())
        || record.home.as_ref().is_some_and(|s| !s.is_empty())
    {
        return Err(Error::Refused);
    }
    let auth = record.auth()?;
    auth.refresh().ok_or(Error::Refused)?;
    Ok(auth)
}
fn target<'a>(rows: &'a [SavedLogin], key: &AccountKey) -> Result<&'a SavedLogin, Error> {
    let mut targets = rows.iter().filter(|r| r.login.key == *key);
    let row = targets.next().ok_or(Error::Missing)?;
    if targets.next().is_some() || row.hidden {
        return Err(Error::Conflict);
    }
    unique(rows, &saved_seat(row)?)?;
    Ok(row)
}
impl Codex {
    pub fn import_access_only(
        &self,
        db: &Arc<Library>,
        bytes: &[u8],
        now: Timestamp,
    ) -> Result<AccountKey, Error> {
        let _guard = lock(db)?;
        let auth = Auth::parse(bytes)?;
        if auth.expires.is_some_and(|at| at <= now) {
            return Err(Error::Expired);
        }
        let root = db.sign_in_root();
        let before = self.capture(root, now, true)?;
        if before.holder(&auth.seat)?.is_some() {
            return Err(Error::Conflict);
        }
        let access = auth.access();
        for e in &before.entries {
            if let Some(other) = e.auth()?
                && (other.hash() == auth.hash() || other.access().0 == access.0)
            {
                return Err(Error::Conflict);
            }
        }
        let rows = db.sign_in_rows(ID)?;
        let existing = unique(&rows, &auth.seat)?;
        let mut duplicate = None;
        for row in &rows {
            let record = Record::read(row)?;
            let token = record
                .auth
                .as_ref()
                .and_then(|raw| raw["tokens"]["access_token"].as_str());
            if token.is_some_and(|token| token.trim().as_bytes() == access.0.as_slice()) {
                let owner = record.auth().map_err(|_| Error::Conflict)?;
                if owner.seat != auth.seat || !record.access_only.unwrap_or(false) {
                    return Err(Error::Conflict);
                }
                duplicate = Some(row);
            }
        }
        let user = View::capture(&before).name(&rows, &auth.seat, &auth.user)?;
        legacy::checked(root, &user)?;
        if self.capture(root, now, true)? != before {
            return Err(Error::Conflict);
        }
        let handle = db.saved(ID)?;
        if let Some(row) = duplicate {
            let current = handle.get(&row.login.key)?;
            if current.record.get() != row.record.get() {
                return Err(Error::Conflict);
            }
            return Ok(current.login.key);
        }
        let id = existing
            .map(|row| row.login.key.id.clone())
            .unwrap_or_else(|| local_id(&auth.seat));
        let patch = raw(
            json!({"agent":ID,"id":id,"user":user,"auth":auth.raw,"accessOnly":true,"plan":auth.plan,"on":true,"hidden":"","refused":"","home":"","held":false,"lapsed":"","seen":now.to_string()}),
        )?;
        handle
            .save(
                &[Replacement {
                    previous: existing,
                    record: &patch,
                    state: None,
                }],
                now,
            )?
            .pop()
            .ok_or(Error::Conflict)
    }
    pub fn reject_access_only(
        &self,
        db: &Arc<Library>,
        key: &AccountKey,
        observed: &Observed,
        now: Timestamp,
    ) -> Result<(), Error> {
        let _guard = lock(db)?;
        let handle = db.saved(ID)?;
        let row = handle.get(key)?;
        let record = Record::read(&row)?;
        if !record.access_only.unwrap_or(false) || record.auth()?.observed()? != *observed {
            return Err(Error::Conflict);
        }
        let patch = raw(json!({"lapsed":"Access token rejected. Import a new token."}))?;
        handle.save(
            &[Replacement {
                previous: Some(&row),
                record: &patch,
                state: None,
            }],
            now,
        )?;
        Ok(())
    }
    pub fn switch(&self, db: &Arc<Library>, key: &AccountKey, now: Timestamp) -> Result<(), Error> {
        let _guard = lock(db)?;
        let before = self.capture(db.sign_in_root(), now, true)?;
        self.activate(db, key, &before, now)
    }
    fn activate(
        &self,
        db: &Arc<Library>,
        key: &AccountKey,
        before: &Capture,
        now: Timestamp,
    ) -> Result<(), Error> {
        let root = db.sign_in_root();
        let rows = db.sign_in_rows(ID)?;
        let want = target(&rows, key)?;
        legacy::checked(root, &want.login.user)?;
        let auth = usable(want)?;
        match before.holder(&auth.seat)? {
            Some(0) => return Ok(()),
            Some(_) => return Err(Error::Conflict),
            None => (),
        }
        let main = &before.entries[0];
        let handle = db.saved(ID)?;
        let mut rollback = None;
        if let Some(current) = main.auth()? {
            let old = unique(&rows, &current.seat)?;
            let user = View::capture(before).name(&rows, &current.seat, &current.user)?;
            legacy::checked(root, &user)?;
            let mut patch = json!({"agent":ID,"user":user,"auth":current.raw,"plan":current.plan,"seen":now.to_string(),"home":"","accessOnly":false});
            if old.is_none() {
                patch["id"] = json!(projection::local_id(&current.seat))
            }
            let patch = raw(patch)?;
            let state = LoginState {
                on: want.login.on,
                paused: false,
                off_until: want.login.off_until,
            };
            let id = handle
                .save(
                    &[Replacement {
                        previous: old,
                        record: &patch,
                        state: Some(state),
                    }],
                    now,
                )?
                .pop()
                .ok_or(Error::Storage)?;
            let updated = handle.get(&id)?;
            if Record::read(&updated)?.auth()?.record()?.get() != current.record()?.get() {
                return Err(Error::Conflict);
            }
            let original = LoginState {
                on: old.is_some_and(|r| r.login.on),
                paused: old.is_some_and(|r| r.login.paused),
                off_until: old.and_then(|r| r.login.off_until),
            };
            rollback = Some((updated, original));
        }
        let change = || {
            if self.capture(root, now, true)? != *before
                || handle.get(key)?.record.get() != want.record.get()
                || rollback.as_ref().is_some_and(|(saved, _)| {
                    !handle
                        .get(&saved.login.key)
                        .is_ok_and(|actual| actual.record.get() == saved.record.get())
                })
            {
                return Err(Error::Conflict);
            }
            let data = auth.record()?;
            self.replace(main, Some(data.get().as_bytes()), now)?;
            Ok(())
        };
        if let Err(error) = change() {
            if let Some((saved, state)) = rollback
                && self
                    .capture(root, now, true)
                    .is_ok_and(|actual| actual == *before)
            {
                let patch = raw(json!({}))?;
                handle
                    .save(
                        &[Replacement {
                            previous: Some(&saved),
                            record: &patch,
                            state: Some(state),
                        }],
                        now,
                    )
                    .map_err(|_| Error::Recovery)?;
            }
            return Err(error);
        }
        storage::mark(root, storage::GONE, &main.path, None)
    }
    pub fn forget(&self, db: &Arc<Library>, key: &AccountKey, now: Timestamp) -> Result<(), Error> {
        let _guard = lock(db)?;
        let root = db.sign_in_root();
        let before = self.capture(root, now, true)?;
        self.remember_local(db, key, &before, now)?;
        let rows = db.sign_in_rows(ID)?;
        let old = target(&rows, key)?;
        legacy::checked(root, &old.login.user)?;
        let seat = saved_seat(old)?;
        let handle = db.saved(ID)?;
        if self.capture(root, now, true)? != before
            || handle.get(key)?.record.get() != old.record.get()
        {
            return Err(Error::Conflict);
        }
        match before.holder(&seat)? {
            Some(0) => {
                let next = rows
                    .iter()
                    .filter(|r| r.login.key != *key)
                    .filter(|r| usable(r).is_ok_and(|a| matches!(before.holder(&a.seat), Ok(None))))
                    .min_by_key(|r| !r.login.enabled());
                if let Some(next) = next {
                    self.activate(db, &next.login.key, &before, now)?;
                    let updated = handle.get(key)?;
                    if saved_seat(&updated)? != seat {
                        return Err(Error::Conflict);
                    }
                    handle.remove(&updated)?;
                    return Ok(());
                }
                let main = &before.entries[0];
                if !main.writable() {
                    return Err(Error::Unavailable);
                }
                let backup =
                    login::Recovery::save(root, main.bytes.as_deref().ok_or(Error::Conflict)?)?;
                if let Err(error) = self.sign_out(main, now) {
                    if error != Error::Recovery
                        && self
                            .capture(root, now, true)
                            .is_ok_and(|actual| actual == before)
                    {
                        backup.clear()?;
                        return Err(error);
                    }
                    return Err(Error::Recovery);
                }
                handle.remove(old).map_err(|_| Error::Recovery)?;
                backup.clear()?;
                return storage::mark(root, storage::GONE, &main.path, None);
            }
            Some(i) => {
                let entry = &before.entries[i];
                storage::mark(
                    root,
                    storage::REMOVED,
                    &entry.path,
                    Some(entry.auth()?.ok_or(Error::Conflict)?.hash()),
                )?;
            }
            None => (),
        }
        handle.remove(old)?;
        Ok(())
    }
    pub(super) fn remember_local(
        &self,
        db: &Arc<Library>,
        key: &AccountKey,
        before: &Capture,
        now: Timestamp,
    ) -> Result<(), Error> {
        if key.provider != ID {
            return Err(Error::Missing);
        }
        let rows = db.sign_in_rows(ID)?;
        if rows.iter().any(|r| r.login.key == *key) {
            return Ok(());
        }
        for (i, entry) in before.entries.iter().enumerate() {
            let Some(auth) = entry.auth()? else { continue };
            if projection::local_id(&auth.seat) != key.id {
                continue;
            }
            if unique(&rows, &auth.seat)?.is_some()
                || before.removed.get(&entry.path) == Some(&auth.hash())
                || self.capture(db.sign_in_root(), now, true)? != *before
            {
                return Err(Error::Conflict);
            }
            let user = View::capture(before).name(&rows, &auth.seat, &auth.user)?;
            let home = if i == 0 { Path::new("") } else { &entry.path };
            let patch = raw(
                json!({"agent":ID,"user":user,"auth":auth.raw,"id":key.id,"home":home,"on":i!=0,"plan":auth.plan}),
            )?;
            db.saved(ID)?.save(
                &[Replacement {
                    previous: None,
                    record: &patch,
                    state: None,
                }],
                now,
            )?;
            return Ok(());
        }
        Err(Error::Missing)
    }
}

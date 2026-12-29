use super::{ID, Location, Saved, Slot, Token, Track, keyring::EntryValue};
use crate::{
    accounts::SavedLogin,
    clock::Timestamp,
    fs_store::{self, Access, FileLock},
    logins::{Error, nonce},
};
use std::{
    future::Future,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Desktop {
    Absent,
    PresentOrUnknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SwitchNotice {
    Unified,
    Legacy,
    DesktopKeepsItsLogin { agy_also_keeps_its_login: bool },
}

#[derive(Clone, Eq, PartialEq)]
struct Entries {
    legacy: Option<EntryValue>,
    unified: Option<EntryValue>,
    selected: bool,
}

impl Entries {
    fn get(&self, slot: Slot) -> Option<&EntryValue> {
        match slot {
            Slot::Legacy => self.legacy.as_ref(),
            Slot::Unified => self.unified.as_ref(),
        }
    }
    fn set(&mut self, slot: Slot, value: Option<EntryValue>) {
        match slot {
            Slot::Legacy => self.legacy = value,
            Slot::Unified => self.unified = value,
        }
    }
    fn active(&self) -> Option<&EntryValue> {
        let (first, second) = if self.selected {
            (Slot::Unified, Slot::Legacy)
        } else {
            (Slot::Legacy, Slot::Unified)
        };
        self.get(first).or_else(|| self.get(second))
    }
}

pub struct Switch {
    location: Location,
    root: PathBuf,
    before: Entries,
    after: Entries,
    notice: SwitchNotice,
    marker: String,
}

impl Switch {
    /// Snapshot both tracks before the caller rechecks the saved account.
    pub async fn prepare(
        root: &Path,
        location: Location,
        row: &SavedLogin,
        desktop: Desktop,
        now: Timestamp,
    ) -> Result<Self, Error> {
        if row.login.key.provider != ID
            || row.hidden
            || row.login.paused
            || row.login.off_until.is_some_and(|at| at > now)
            || (!row.login.on && row.login.off_until.is_none())
        {
            return Err(Error::Conflict);
        }
        let saved = Saved::read(row)?;
        let unified = match saved.unified_for(row, now) {
            Ok(token) => Some(token),
            Err(Error::Missing) => None,
            Err(error) => return Err(error),
        };
        let legacy = match &saved.auth {
            Some(auth)
                if !saved.refused
                    && auth.track()? == Track::Legacy
                    && !auth.refresh_token.is_empty() =>
            {
                Some(auth.as_token(&row.login.user, &row.login.plan, now)?)
            }
            _ => None,
        };
        let before = location.snapshot().await?;
        let mut after = before.clone();
        if let Some(token) = legacy {
            select_token(&location, &mut after, token);
        } else if unified.is_none() {
            return Err(Error::Missing);
        }
        let notice = if let Some(token) = unified {
            select_token(&location, &mut after, token);
            after.selected = true;
            SwitchNotice::Unified
        } else if desktop == Desktop::Absent {
            after.selected = false;
            SwitchNotice::Legacy
        } else {
            SwitchNotice::DesktopKeepsItsLogin {
                agy_also_keeps_its_login: before.selected,
            }
        };
        Ok(Self {
            location,
            root: root.into(),
            before,
            after,
            notice,
            marker: nonce()?,
        })
    }

    /// The caller rechecks its A1 record while this switch excludes other moepie
    /// switches. The agy process itself does not participate in this lock.
    pub async fn apply(
        &self,
        check: impl Future<Output = Result<(), Error>>,
    ) -> Result<SwitchNotice, Error> {
        let _lock = self.lock().await?;
        check.await?;
        self.location.require(&self.before).await?;
        if self.after != self.before {
            self.backup()?;
        }
        fs_store::write_atomic(&self.marker_path(), self.marker.as_bytes(), Access::Private)
            .map_err(|_| Error::Storage)?;
        if self.after != self.before {
            self.location.install(&self.before, &self.after).await?;
        }
        Ok(self.notice)
    }

    /// Reassert a completed switch only while a previously observed process is
    /// alive. Return false when the caller must stop watching.
    pub async fn recheck(
        &self,
        previously_running: bool,
        check: impl Future<Output = Result<(), Error>>,
    ) -> Result<bool, Error> {
        if !previously_running || self.before == self.after {
            return Ok(false);
        }
        let _lock = self.lock().await?;
        let marker = fs_store::read(&self.marker_path()).map_err(|_| Error::Storage)?;
        if marker.as_deref() != Some(self.marker.as_bytes()) {
            return Ok(false);
        }
        check.await?;
        let current = self.location.snapshot().await?;
        // A selector-only edit may be an explicit choice made in the CLI.
        if current.selected != self.after.selected
            && (self.before.selected == self.after.selected
                || (current.legacy == self.after.legacy && current.unified == self.after.unified))
        {
            return Ok(false);
        }
        // A byte change, even on the other track or with the same refresh
        // token, may be a later sign-in. Only a recognizable replaced login
        // in a slot this switch wrote is eligible for restoration.
        for slot in [Slot::Legacy, Slot::Unified] {
            let actual = current.get(slot);
            let after = self.after.get(slot);
            let before = self.before.get(slot);
            if actual != after && (before == after || actual.is_none() || actual != before) {
                return Ok(false);
            }
        }
        self.location.install(&current, &self.after).await?;
        Ok(true)
    }

    async fn lock(&self) -> Result<FileLock, Error> {
        let path = self.root.join("agy-switch.lock");
        let guard =
            tokio::task::spawn_blocking(move || FileLock::take(&path, Duration::from_secs(3)))
                .await
                .map_err(|_| Error::Storage)?
                .map_err(|_| Error::Busy)?;
        guard.cross_process().then_some(guard).ok_or(Error::Busy)
    }

    fn marker_path(&self) -> PathBuf {
        self.root.join("agy-switch-generation")
    }

    fn backup(&self) -> Result<(), Error> {
        let live = self.before.active();
        let displaced = [Slot::Legacy, Slot::Unified].into_iter().find_map(|slot| {
            let old = self.before.get(slot)?;
            (Some(old) != live && self.after.get(slot) != Some(old)).then_some(old)
        });
        for (name, raw) in [
            ("agy-keyring-backup.json", live),
            ("agy-keyring-backup-other.json", displaced),
        ] {
            if let Some(raw) = raw {
                fs_store::write_atomic(&self.root.join(name), raw.raw.as_bytes(), Access::Private)
                    .map_err(|_| Error::Storage)?;
            }
        }
        Ok(())
    }
}

fn select_token(location: &Location, state: &mut Entries, token: Token) {
    let slot = token.track().into();
    let already = state
        .get(slot)
        .and_then(|value| Token::parse(&value.raw).ok())
        .is_some_and(|live| live.same_login(&token));
    if !already {
        state.set(slot, Some(location.encode(token.raw())));
    }
}

impl Location {
    async fn snapshot(&self) -> Result<Entries, Error> {
        let selected = self.unified_active()?;
        let legacy = self.read_entry(Slot::Legacy).await?;
        let unified = self.read_entry(Slot::Unified).await?;
        if self.unified_active()? != selected {
            return Err(Error::Conflict);
        }
        for (slot, raw) in [(Slot::Legacy, &legacy), (Slot::Unified, &unified)] {
            if let Some(raw) = raw
                && Slot::from(Token::parse(&raw.raw)?.track()) != slot
            {
                return Err(Error::Storage);
            }
        }
        Ok(Entries {
            legacy,
            unified,
            selected,
        })
    }

    async fn require(&self, expected: &Entries) -> Result<(), Error> {
        if &self.snapshot().await? != expected {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    async fn install(&self, before: &Entries, after: &Entries) -> Result<(), Error> {
        let mut expected = before.clone();
        if let Err(error) = self.change(&mut expected, after).await {
            // A dispatched OS operation can finish after its deadline. A
            // read at this point cannot distinguish it from a failed write.
            if matches!(error, Error::Timeout | Error::Recovery) {
                return Err(Error::Recovery);
            }
            // Roll back only a fully known intermediate state. A different
            // snapshot may be the user's new sign-in or an ambiguous OS write.
            return match self.require(&expected).await {
                Ok(()) if &expected != before => self
                    .change(&mut expected, before)
                    .await
                    .map_or(Err(Error::Recovery), |()| Err(error)),
                Ok(()) => Err(error),
                Err(Error::Conflict) if error == Error::Conflict => Err(Error::Conflict),
                Err(_) => Err(Error::Recovery),
            };
        }
        Ok(())
    }

    async fn change(&self, expected: &mut Entries, target: &Entries) -> Result<(), Error> {
        for slot in [Slot::Legacy, Slot::Unified] {
            let value = target.get(slot);
            if expected.get(slot) != value {
                self.require(expected).await?;
                self.write_entry(slot, value).await?;
                expected.set(slot, value.cloned());
            }
        }
        if expected.selected != target.selected {
            self.require(expected).await?;
            self.select(target.selected)?;
            expected.selected = target.selected;
        }
        self.require(expected).await
    }
}

impl Location {
    pub async fn active(&self) -> Result<Option<Token>, Error> {
        self.snapshot()
            .await?
            .active()
            .map(|value| Token::parse(&value.raw))
            .transpose()
    }
}

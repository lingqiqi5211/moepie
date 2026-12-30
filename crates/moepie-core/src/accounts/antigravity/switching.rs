use super::{ID, Location, Saved, Slot, Token, Track, keyring::EntryValue};
use crate::{
    accounts::SavedLogin,
    clock::Timestamp,
    fs_store::{self, Access, FileLock},
    logins::{Error, Observed, nonce},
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

#[derive(Debug, Eq, PartialEq)]
pub struct LoginChange {
    pub prev: String,
    pub user: String,
}

#[derive(Debug, Eq, PartialEq)]
pub enum GuardStatus {
    Watching,
    Stopped(Option<LoginChange>),
}

#[derive(Clone, Eq, PartialEq)]
struct Entries {
    legacy: Option<EntryValue>,
    unified: Option<EntryValue>,
    selected: bool,
}

const SLOTS: [Slot; 2] = [Slot::Legacy, Slot::Unified];

impl Entries {
    fn login(&self, slot: Slot) -> Result<Option<Observed>, Error> {
        self.get(slot)
            .map(|value| {
                let token = Token::parse(&value.raw)?;
                Observed::new(
                    token.user().to_ascii_lowercase(),
                    token.auth().refresh_token.as_bytes(),
                )
            })
            .transpose()
    }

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
    fn change_to(&self, next: &Self) -> Option<LoginChange> {
        let user = Token::parse(&next.active()?.raw).ok()?.user().to_owned();
        let prev = self
            .active()
            .and_then(|entry| Token::parse(&entry.raw).ok())
            .map(|token| token.user().to_owned())
            .unwrap_or_default();
        (!prev.eq_ignore_ascii_case(&user)).then_some(LoginChange { prev, user })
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
    selected_grants: [bool; 2],
    displaced: [Vec<Observed>; 2],
    notice: SwitchNotice,
    marker: String,
}

fn grants(row: &SavedLogin, now: Timestamp) -> Result<[Option<Token>; 2], Error> {
    if row.login.key.provider != ID
        || row.hidden
        || row.login.paused
        || row.login.off_until.is_some_and(|at| at > now)
        || (!row.login.on && row.login.off_until.is_none())
    {
        return Err(Error::Conflict);
    }
    let saved = Saved::read(row)?;
    if row.login.lapsed.is_some() || saved.held || saved.access_only {
        return Err(Error::Conflict);
    }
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
    Ok([legacy, unified])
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
        let [legacy, unified] = grants(row, now)?;
        let selected_grants = [legacy.is_some(), unified.is_some()];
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
                agy_also_keeps_its_login: before.selected && before.unified.is_some(),
            }
        };
        let mut displaced = [Vec::new(), Vec::new()];
        for slot in SLOTS {
            if before.get(slot) != after.get(slot)
                && let Some(login) = before.login(slot)?
            {
                displaced[slot as usize].push(login);
            }
        }
        Ok(Self {
            location,
            root: root.into(),
            before,
            after,
            selected_grants,
            displaced,
            notice,
            marker: nonce()?,
        })
    }

    /// Snapshot a new switch for the same store as the caller's live guard.
    pub async fn prepare_next(
        &self,
        row: &SavedLogin,
        desktop: Desktop,
        now: Timestamp,
    ) -> Result<Self, Error> {
        Self::prepare(&self.root, self.location.clone(), row, desktop, now).await
    }

    /// The caller rechecks its A1 record while this switch excludes other moepie
    /// switches. The agy process itself does not participate in this lock.
    pub async fn apply(
        &mut self,
        check: impl Future<Output = Result<(), Error>>,
    ) -> Result<SwitchNotice, Error> {
        self.apply_after(None, check).await
    }

    /// Inherit displaced logins only from the caller's still-watched guard.
    /// The observations stay with that guard and are dropped when it ends.
    pub async fn apply_after(
        &mut self,
        previous: Option<&Self>,
        check: impl Future<Output = Result<(), Error>>,
    ) -> Result<SwitchNotice, Error> {
        let _lock = self.lock().await?;
        check.await?;
        self.location.require(&self.before).await?;
        if let Some(previous) = previous {
            self.inherit(previous)?;
        }
        let marker = self.marker_path();
        fs_store::probe_replace(&marker).map_err(|_| Error::Storage)?;
        if self.after == self.before {
            self.publish_marker()?;
            return Ok(self.notice);
        }
        self.backup()?;
        if let Err(error) = self.location.install(&self.before, &self.after).await {
            if error == Error::Recovery {
                // The old guard must stop when we cannot establish the store's state.
                let _ = self.publish_marker();
            }
            return Err(error);
        }
        if let Err(error) = self.publish_marker() {
            // The same exact preconditions apply to compensation after a
            // failed marker write as after a failed credential write.
            let mut installed = self.after.clone();
            self.location
                .change(&mut installed, &self.before)
                .await
                .map_err(|_| Error::Recovery)?;
            return Err(error);
        }
        Ok(self.notice)
    }

    fn publish_marker(&self) -> Result<(), Error> {
        fs_store::write_atomic(&self.marker_path(), self.marker.as_bytes(), Access::Private)
            .map_err(|_| Error::Storage)
    }

    fn inherit(&mut self, previous: &Self) -> Result<(), Error> {
        if self.root != previous.root
            || !self.location.same_store(&previous.location)
            || self.before.selected != previous.after.selected
            || !previous.is_current()?
        {
            return Ok(());
        }
        for slot in SLOTS {
            if self.before.login(slot)? != previous.after.login(slot)? {
                return Ok(());
            }
        }
        // A live writer can still restore an older login to a slot that
        // this switch left untouched, including a repeated selection.
        for slot in SLOTS {
            let chosen = self.after.login(slot)?;
            let logins = &mut self.displaced[slot as usize];
            for login in &previous.displaced[slot as usize] {
                if Some(login) != chosen.as_ref() && !logins.contains(login) {
                    logins.push(login.clone());
                }
            }
        }
        Ok(())
    }

    /// The applied switch read both slots and the selection back under the lock.
    pub fn confirmed_login_change(&self) -> Option<LoginChange> {
        self.before.change_to(&self.after)
    }

    pub fn has_displaced_logins(&self) -> bool {
        self.displaced.iter().any(|logins| !logins.is_empty())
    }

    /// Reassert a completed switch only while a previously observed process is
    /// alive. Return false when the caller must stop watching.
    pub async fn recheck(
        &mut self,
        previously_running: bool,
        check: impl Future<Output = Result<(), Error>>,
    ) -> Result<bool, Error> {
        Ok(self.recheck_observed(previously_running, check).await? == GuardStatus::Watching)
    }

    /// Report an external login only from the snapshot that ends this guard.
    pub async fn recheck_observed(
        &mut self,
        previously_running: bool,
        check: impl Future<Output = Result<(), Error>>,
    ) -> Result<GuardStatus, Error> {
        self.watch(previously_running, async { check.await.map(|()| None) })
            .await
    }

    /// Recheck the saved grants under the same lock as the displaced writer.
    pub async fn recheck_saved(
        &mut self,
        previously_running: bool,
        check: impl Future<Output = Result<(SavedLogin, Timestamp), Error>>,
    ) -> Result<GuardStatus, Error> {
        self.watch(previously_running, async { check.await.map(Some) })
            .await
    }

    fn restoration(&self, row: &SavedLogin, now: Timestamp) -> Result<Entries, Error> {
        let mut restore = self.after.clone();
        // A retained Desktop slot can belong to another account. Only compare
        // grants installed by this switch, including the unselected legacy one.
        let saved = grants(row, now).map_err(|_| Error::Conflict)?;
        for (slot, fresh) in SLOTS.into_iter().zip(saved) {
            if self.selected_grants[slot as usize] != fresh.is_some() {
                return Err(Error::Conflict);
            }
            let Some(fresh) = fresh else { continue };
            let last = self.after.get(slot).ok_or(Error::Conflict)?;
            let observed = Token::parse(&last.raw)?;
            if !observed.same_login(&fresh) {
                return Err(Error::Conflict);
            }
            if fresh.live_at(now) && fresh.expiry > observed.expiry {
                restore.set(slot, Some(self.location.encode(fresh.raw())));
            }
        }
        Ok(restore)
    }

    async fn watch(
        &mut self,
        previously_running: bool,
        check: impl Future<Output = Result<Option<(SavedLogin, Timestamp)>, Error>>,
    ) -> Result<GuardStatus, Error> {
        if !previously_running || !self.has_displaced_logins() {
            return Ok(GuardStatus::Stopped(None));
        }
        let _lock = self.lock().await?;
        if !self.is_current()? {
            return Ok(GuardStatus::Stopped(None));
        }
        let restore = match check.await? {
            Some((row, now)) => self.restoration(&row, now)?,
            None => self.after.clone(),
        };
        let current = self.location.snapshot().await?;
        let mut target = current.clone();
        for slot in SLOTS {
            let actual = current.login(slot)?;
            if actual == self.after.login(slot)? {
                continue;
            }
            if !actual.is_some_and(|login| self.displaced[slot as usize].contains(&login)) {
                return Ok(GuardStatus::Stopped(self.after.change_to(&current)));
            }
            target.set(slot, restore.get(slot).cloned());
        }
        // A selector-only edit may be an explicit choice made in the CLI.
        // When a displaced login also came back, restore the selection with it.
        if current.selected != self.after.selected && target == current {
            return Ok(GuardStatus::Stopped(self.after.change_to(&current)));
        }
        target.selected = self.after.selected;
        if target != current {
            self.location.install(&current, &target).await?;
        }
        // The selected account can renew as well. Use its latest bytes if a
        // displaced process later writes back over it.
        self.after = target;
        Ok(GuardStatus::Watching)
    }

    fn is_current(&self) -> Result<bool, Error> {
        let marker = fs_store::read(&self.marker_path()).map_err(|_| Error::Storage)?;
        Ok(marker.as_deref() == Some(self.marker.as_bytes()))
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
        for slot in SLOTS {
            let (old, new) = (before.get(slot), after.get(slot));
            if old != new {
                self.check_write(slot, old, new)?;
                self.check_write(slot, new, old)?;
            }
        }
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
                Err(Error::Conflict) if error == Error::Conflict && &expected == before => {
                    Err(Error::Conflict)
                }
                Err(_) => Err(Error::Recovery),
            };
        }
        Ok(())
    }

    async fn change(&self, expected: &mut Entries, target: &Entries) -> Result<(), Error> {
        for slot in SLOTS {
            let value = target.get(slot);
            if expected.get(slot) != value {
                self.require(expected).await?;
                self.change_entry(slot, expected.get(slot), value).await?;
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

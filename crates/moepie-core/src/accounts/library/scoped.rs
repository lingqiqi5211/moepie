use super::*;

pub(super) struct Scoped {
    pub(super) library: Arc<Library>,
    pub(super) recovery: Option<Recovery>,
    pub(super) source: Arc<dyn Source>,
}
impl Scoped {
    pub(super) fn renew_record(
        &self,
        previous: &SavedLogin,
        credentials: (&RawValue, Option<&str>),
        home: Option<&Path>,
        now: Timestamp,
    ) -> Result<(), Error> {
        if let Some(Generation(_, _, Some(token))) = &previous.generation
            && Some(token) != self.recovery.as_ref()
        {
            return Err(Error::Conflict);
        }
        self.library.write(now, Some(previous), |rows| {
            let i = rows.checked(self.source.as_ref(), previous)?;
            rows.0[i].renew(credentials, home, now)
        })
    }
}
impl SavedLogins for Scoped {
    fn get(&self, key: &AccountKey) -> Result<SavedLogin, Error> {
        let _writer = locked(&self.library.writers);
        self.library.check()?;
        if key.provider != self.source.provider() {
            return Err(Error::NotFound);
        }
        let _lock = if self.library.gateway {
            let lock = self.library.disk.lock()?;
            self.library.check()?;
            Some(lock)
        } else {
            None
        };
        let file = self.library.disk.load()?;
        let generation = self.library.generation(&file, key)?;
        if let Some(Generation(_, _, Some(token))) = &generation
            && Some(token) != self.recovery.as_ref()
        {
            return Err(Error::Conflict);
        }
        let i = file.rows.index(self.source.agent(), &key.id)?;
        let mut saved = file.rows.0[i].saved(&key.provider)?;
        saved.generation = generation;
        Ok(saved)
    }

    fn renew(
        &self,
        previous: &SavedLogin,
        auth: &RawValue,
        plan: Option<&str>,
        now: Timestamp,
    ) -> Result<(), Error> {
        self.renew_record(previous, (auth, plan), None, now)
    }

    fn renew_antigravity(
        &self,
        previous: &SavedLogin,
        next: &antigravity::Renewed,
        now: Timestamp,
    ) -> Result<(), Error> {
        if self.source.agent() != antigravity::ID
            || self.source.provider() != antigravity::ID
            || previous.login.agent != antigravity::ID
        {
            return Err(Error::Conflict);
        }
        if let Some(Generation(_, _, Some(token))) = &previous.generation
            && Some(token) != self.recovery.as_ref()
        {
            return Err(Error::Conflict);
        }
        self.library.write(now, Some(previous), |rows| {
            let i = rows.checked(self.source.as_ref(), previous)?;
            rows.0[i].renew_antigravity(next, now)
        })
    }

    fn save(&self, batch: &[Replacement<'_>], now: Timestamp) -> Result<Vec<AccountKey>, Error> {
        self.library.write_checked(
            now,
            (None, Some(self.source.agent())),
            |rows| rows.replace(self.source.as_ref(), batch),
            || Ok(()),
        )
    }

    fn remove(&self, previous: &SavedLogin) -> Result<(), Error> {
        self.library.write_checked(
            self.library.clock.now(),
            (None, Some(self.source.agent())),
            |rows| {
                let i = rows.checked(self.source.as_ref(), previous)?;
                rows.remove(i)
            },
            || Ok(()),
        )
    }
}

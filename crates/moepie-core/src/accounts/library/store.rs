use super::*;

impl Store for Library {
    fn snapshot(
        &self,
        providers: &Arc<ProviderSet>,
        now: Timestamp,
    ) -> Result<Arc<Snapshot>, Error> {
        let mut published = locked(&self.published);
        let state = published.as_mut().ok_or(Error::Unavailable)?;
        if let Some((old, since, snapshot)) = &state.cached
            && Arc::ptr_eq(providers, old)
            && now >= *since
            && snapshot.next_change.is_none_or(|at| now < at)
        {
            return Ok(snapshot.clone());
        }
        let mut accounts = HashMap::new();
        let mut unavailable = HashSet::new();
        let mut next_change = None;
        for source in &self.sources {
            let id = source.provider();
            let Some(p) = providers.get(id) else {
                continue;
            };
            let Some(logins) = state.facts.pools.get(id) else {
                if state.facts.discovery != Discovery::Disabled {
                    unavailable.insert(id.to_owned());
                }
                continue;
            };
            let rows = match codex::legacy::validate(p, logins)
                .and_then(|()| preferences::apply(p, logins, now))
            {
                Ok(rows) => rows,
                Err(_) if self.gateway => {
                    unavailable.insert(id.to_owned());
                    continue;
                }
                Err(e) => return Err(e),
            };
            for at in logins
                .iter()
                .flat_map(|l| [l.off_until, l.expires])
                .flatten()
                .filter(|at| *at > now)
            {
                next_change = Some(next_change.map_or(at, |old: Timestamp| old.min(at)));
            }
            accounts.insert(id.to_owned(), rows);
        }
        let snapshot = Arc::new(Snapshot {
            discovery: state.facts.discovery,
            unavailable: Arc::new(unavailable),
            accounts,
            next_change,
            codex_credentials: state.facts.codex_credentials.clone(),
            claude_owners: state.facts.claude_owners.clone(),
        });
        state.cached = Some((providers.clone(), now, snapshot.clone()));
        Ok(snapshot)
    }

    fn reload(&self, now: Timestamp) -> Result<(), Error> {
        let _writer = locked(&self.writers);
        if self.gateway {
            self.publish(self.gateway_facts(now, Some(self)));
            return Ok(());
        }
        match self.check() {
            Err(Error::DiscoveryOff) => return Ok(()),
            result => result?,
        }
        let loaded = self.disk.load()?;
        let discovery = if loaded.damaged.is_some() {
            Discovery::Recovered
        } else {
            Discovery::Enabled
        };
        self.publish(self.facts(&loaded.rows, loaded.bytes.as_deref(), now, discovery)?);
        Ok(())
    }

    fn edit(&self, edit: Edit, now: Timestamp) -> Result<(), Error> {
        match edit {
            Edit::Order { provider, ids } => self.write(now, None, |rows| {
                let source = self.source(&provider)?;
                let logins = project(rows, source.as_ref(), now)?;
                order(rows, source.agent(), logins, &ids, now)
            }),
            Edit::Set {
                key,
                setting: setting @ (Setting::On | Setting::Off | Setting::OffUntil(_)),
            } => self.write(now, None, |rows| {
                let source = self.source(&key.provider)?;
                let logins = project(rows, source.as_ref(), now)?;
                switch(rows, logins, key, setting, now)
            }),
            Edit::Set { key, setting } => self.preference(key, setting, now),
        }
    }

    fn subscribe(&self) -> watch::Receiver<()> {
        self.changes.subscribe()
    }
}

fn order(
    rows: &mut Records,
    agent: &str,
    mut logins: Vec<Login>,
    ids: &[String],
    now: Timestamp,
) -> Result<(), Error> {
    if ids.is_empty() || logins.len() != ids.len() {
        return Err(Error::Conflict);
    }
    for l in &mut logins {
        l.wake(now);
    }
    let mut known: HashMap<_, _> = logins.iter().map(|l| (&l.key.id, l)).collect();
    for (i, id) in ids.iter().enumerate() {
        let login = known.remove(id).ok_or(Error::Conflict)?;
        if i == 0 && !login.on {
            return Err(Error::InvalidSetting);
        }
        let index = rows.index(agent, id)?;
        rows.0[index].rank(i + 1)?;
    }
    Ok(())
}

fn switch(
    rows: &mut Records,
    mut logins: Vec<Login>,
    key: AccountKey,
    setting: Setting,
    now: Timestamp,
) -> Result<(), Error> {
    for login in &mut logins {
        login.wake(now);
    }
    let login = logins
        .iter()
        .find(|l| l.key == key)
        .ok_or(Error::NotFound)?;
    let i = rows.index(&login.agent, &key.id)?;
    let active = login.active || login.first;
    let on =
        matches!(setting, Setting::On) || matches!(setting, Setting::OffUntil(at) if at <= now);
    if active && !on && !logins.iter().any(|l| l.key != key && l.on) {
        return Err(Error::InvalidSetting);
    }
    let state = LoginState {
        on: if active { rows.0[i].stored_on() } else { on },
        paused: active && !on,
        off_until: match setting {
            Setting::OffUntil(at) if !on => Some(at),
            _ => None,
        },
    };
    rows.0[i].state(state)
}

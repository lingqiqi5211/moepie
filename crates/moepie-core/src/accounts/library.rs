use super::{disk::Disk, records::Records, *};
use crate::clock::Clock;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    path::Path,
    sync::{Mutex, MutexGuard, PoisonError},
};

/// A configured subscription with no local sign-in observations yet. A host
/// adapter replaces this source when it knows more than the saved facts.
pub struct StoredSource(pub String);
impl Source for StoredSource {
    fn provider(&self) -> &str {
        &self.0
    }
    fn agent(&self) -> &str {
        &self.0
    }
    fn logins(&self, saved: &[SavedLogin], _: Timestamp) -> Result<Vec<Login>, Error> {
        Ok(saved
            .iter()
            .filter(|s| !s.hidden)
            .map(|s| s.login.clone())
            .collect())
    }
}

/// One directory and its registered sources. Disk operations serialize with
/// one another, never with request reads. Only public facts enter the cache.
pub struct Library {
    disk: Disk,
    clock: Arc<dyn Clock>,
    sources: Vec<Arc<dyn Source>>,
    writers: Mutex<()>,
    published: Mutex<Option<Published>>,
    changes: watch::Sender<()>,
}

#[derive(PartialEq)]
struct Facts {
    discovery: Discovery,
    digest: Option<[u8; 32]>,
    pools: HashMap<String, Vec<Login>>,
}

struct Published {
    facts: Facts,
    // One projection, replaced on generation changes and deadline crossings.
    cached: Option<(Arc<ProviderSet>, Timestamp, Arc<Snapshot>)>,
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Library {
    /// Call reload before taking the first snapshot. All paths are explicit.
    pub fn new(
        root: &Path,
        clock: Arc<dyn Clock>,
        sources: Vec<Arc<dyn Source>>,
    ) -> Result<Self, Error> {
        let mut providers = HashSet::new();
        let mut agents = HashSet::new();
        for s in &sources {
            if s.agent().trim().is_empty()
                || s.agent() == "dimagent"
                || !valid(s.provider())
                || !providers.insert(s.provider())
                || !agents.insert(s.agent())
            {
                return Err(Error::InvalidData);
            }
        }
        Ok(Self {
            disk: Disk::new(root, clock.clone()),
            clock,
            sources,
            writers: Mutex::new(()),
            published: Mutex::new(None),
            changes: watch::channel(()).0,
        })
    }

    /// Compare a watcher's disk inputs without changing a pinned request's data.
    /// Custom adapters with external observations should call reload directly.
    pub fn disk_changed(&self) -> Result<bool, Error> {
        let disabled = self.disk.disabled()?;
        let (status, digest) = {
            let slot = locked(&self.published);
            let Some(s) = slot.as_ref() else {
                return Ok(true);
            };
            (s.facts.discovery, s.facts.digest)
        };
        if disabled || status == Discovery::Disabled {
            return Ok(disabled != (status == Discovery::Disabled));
        }
        if status == Discovery::Enabled {
            return Ok(digest != fingerprint(self.disk.primary()?.as_deref()));
        }
        let loaded = self.disk.load()?;
        Ok(loaded.damaged.is_none() || digest != fingerprint(loaded.bytes.as_deref()))
    }

    pub fn saved(self: &Arc<Self>, provider: &str) -> Result<Arc<dyn SavedLogins>, Error> {
        Ok(Arc::new(Scoped {
            library: self.clone(),
            source: self.source(provider)?.clone(),
        }))
    }

    fn source(&self, provider: &str) -> Result<&Arc<dyn Source>, Error> {
        self.sources
            .iter()
            .find(|s| s.provider() == provider)
            .ok_or(Error::NotFound)
    }

    fn publish(&self, facts: Facts) {
        let mut slot = locked(&self.published);
        if slot.as_ref().is_some_and(|old| old.facts == facts) {
            return;
        }
        *slot = Some(Published {
            facts,
            cached: None,
        });
        drop(slot);
        self.changes.send_replace(());
    }

    fn check(&self) -> Result<(), Error> {
        if self.disk.disabled()? {
            self.publish(Facts {
                discovery: Discovery::Disabled,
                digest: None,
                pools: HashMap::new(),
            });
            return Err(Error::DiscoveryOff);
        }
        Ok(())
    }

    fn facts(
        &self,
        rows: &Records,
        bytes: Option<&[u8]>,
        now: Timestamp,
        discovery: Discovery,
    ) -> Result<Facts, Error> {
        let mut pools = HashMap::new();
        for source in &self.sources {
            let logins = project(rows, source.as_ref(), now)?;
            pools.insert(source.provider().to_owned(), logins);
        }
        Ok(Facts {
            discovery,
            digest: fingerprint(bytes),
            pools,
        })
    }

    fn write<T>(
        &self,
        now: Timestamp,
        edit: impl FnOnce(&mut Records) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let _writer = locked(&self.writers);
        self.check()?;
        let _lock = self.disk.lock()?;
        self.check()?;
        let mut loaded = self.disk.load()?;
        let result = edit(&mut loaded.rows)?;
        let bytes = loaded.rows.encode(&self.sources, now)?;
        let facts = self.facts(&loaded.rows, Some(&bytes), now, Discovery::Enabled)?;
        self.check()?;
        self.disk.commit(&loaded, &bytes)?;
        self.publish(facts);
        Ok(result)
    }

    fn preference(&self, key: AccountKey, setting: Setting, now: Timestamp) -> Result<(), Error> {
        let _writer = locked(&self.writers);
        self.check()?;
        let _lock = self.disk.lock()?;
        self.check()?;
        let loaded = self.disk.load()?;
        let source = self.source(&key.provider)?;
        let logins = project(&loaded.rows, source.as_ref(), now)?;
        let login = logins
            .iter()
            .find(|l| l.key == key)
            .ok_or(Error::NotFound)?;
        if preferences::update(&self.disk.root, login, setting)? {
            self.changes.send_replace(());
        }
        Ok(())
    }
}

fn fingerprint(bytes: Option<&[u8]>) -> Option<[u8; 32]> {
    bytes.map(|b| Sha256::digest(b).into())
}

fn valid(value: &str) -> bool {
    !value.is_empty()
        && !value.contains(['/', '@', '#'])
        && !value.contains(char::is_whitespace)
        && !value.contains(char::is_control)
}

fn project(rows: &Records, source: &dyn Source, now: Timestamp) -> Result<Vec<Login>, Error> {
    let saved = rows
        .0
        .iter()
        .filter(|row| row.agent() == source.agent())
        .map(|row| row.saved(source.provider()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut logins = source.logins(&saved, now)?;
    let mut ids = HashSet::new();
    for login in &logins {
        if login.key.provider != source.provider()
            || login.agent != source.agent()
            || !valid(&login.key.id)
            || login.user.trim().is_empty()
            || !ids.insert(login.key.id.to_lowercase())
        {
            return Err(Error::InvalidData);
        }
    }
    // Pausing the active login is conditional on another login taking its place.
    if !logins.iter().any(|l| {
        l.on && !l.active && !l.first || l.off_until.is_some_and(|at| at <= now) && !l.paused
    }) {
        for l in &mut logins {
            if l.active || l.first {
                l.paused = false;
            }
        }
    }
    Ok(logins)
}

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
        let mut next_change = None;
        for (id, logins) in &state.facts.pools {
            let Some(p) = providers.get(id) else {
                continue;
            };
            for at in logins
                .iter()
                .flat_map(|l| [l.off_until, l.expires])
                .flatten()
                .filter(|at| *at > now)
            {
                next_change = Some(next_change.map_or(at, |old: Timestamp| old.min(at)));
            }
            accounts.insert(id.clone(), preferences::apply(p, logins, now)?);
        }
        let snapshot = Arc::new(Snapshot {
            discovery: state.facts.discovery,
            accounts,
            next_change,
        });
        state.cached = Some((providers.clone(), now, snapshot.clone()));
        Ok(snapshot)
    }

    fn reload(&self, now: Timestamp) -> Result<(), Error> {
        let _writer = locked(&self.writers);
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
            Edit::Order { provider, ids } => self.write(now, |rows| {
                let source = self.source(&provider)?;
                let logins = project(rows, source.as_ref(), now)?;
                order(rows, source.agent(), logins, &ids, now)
            }),
            Edit::Set {
                key,
                setting: setting @ (Setting::On | Setting::Off | Setting::OffUntil(_)),
            } => self.write(now, |rows| {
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

struct Scoped {
    library: Arc<Library>,
    source: Arc<dyn Source>,
}
impl SavedLogins for Scoped {
    fn get(&self, key: &AccountKey) -> Result<SavedLogin, Error> {
        let _writer = locked(&self.library.writers);
        self.library.check()?;
        if key.provider != self.source.provider() {
            return Err(Error::NotFound);
        }
        let rows = self.library.disk.load()?.rows;
        let i = rows.index(self.source.agent(), &key.id)?;
        rows.0[i].saved(&key.provider)
    }

    fn save(&self, batch: &[Replacement<'_>], now: Timestamp) -> Result<Vec<AccountKey>, Error> {
        self.library
            .write(now, |rows| rows.replace(self.source.as_ref(), batch))
    }

    fn remove(&self, previous: &SavedLogin) -> Result<(), Error> {
        self.library.write(self.library.clock.now(), |rows| {
            let i = rows.checked(self.source.as_ref(), previous)?;
            rows.0.remove(i);
            Ok(())
        })
    }
}

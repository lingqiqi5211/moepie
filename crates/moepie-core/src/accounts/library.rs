use super::{
    disk::{Disk, Loaded},
    records::{Records, project, source_rows, valid_identifier},
    *,
};
use crate::clock::Clock;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    path::Path,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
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
    /// Runtime readers must never repair a damaged primary as a side effect of an edit.
    gateway: bool,
    writers: Mutex<()>,
    published: Mutex<Option<Published>>,
    changes: watch::Sender<()>,
}

#[derive(Clone, PartialEq)]
struct Facts {
    discovery: Discovery,
    digest: Option<[u8; 32]>,
    pools: HashMap<String, Vec<Login>>,
    codex_credentials: Arc<HashMap<AccountKey, codex::Observation>>,
}

// A backup can disappear and return with identical bytes. Invalidate private
// access across pinned frames without changing their public account lists.
#[derive(Clone, Default)]
struct Recovery(Arc<AtomicBool>);

impl PartialEq for Recovery {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(PartialEq)]
pub(super) struct Generation(Discovery, [u8; 32], Option<Recovery>);

impl Generation {
    pub(super) fn primary(&self) -> bool {
        self.0 == Discovery::Enabled && self.2.is_none()
    }
}

struct Published {
    facts: Facts,
    recovery: Option<Recovery>,
    // One projection, replaced on generation changes and deadline crossings.
    cached: Option<(Arc<ProviderSet>, Timestamp, Arc<Snapshot>)>,
}

impl Published {
    fn retired(&self) -> bool {
        self.recovery
            .as_ref()
            .is_some_and(|token| token.0.load(Ordering::Acquire))
    }
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Library {
    pub(crate) fn note_plugin_lapse<T>(
        root: &Path,
        clock: Arc<dyn Clock>,
        edit: PluginLapse<'_>,
        confirm: impl FnOnce() -> Result<T, Error>,
    ) -> Result<bool, Error> {
        let disk = Disk::new(root, clock);
        if disk.disabled()? {
            return Ok(false);
        }
        let mut loaded = disk.current()?;
        let Some(mut bytes) = loaded.rows.plugin_lapse(loaded.bytes.as_deref(), edit)? else {
            return Ok(false);
        };
        let _lock = disk.lock()?;
        if disk.disabled()? {
            return Ok(false);
        }
        let mut current = disk.current()?;
        if current.bytes != loaded.bytes {
            let Some(updated) = current.rows.plugin_lapse(current.bytes.as_deref(), edit)? else {
                return Ok(false);
            };
            bytes = updated;
        }
        // Keep the caller's short credential lock through the atomic write.
        let _confirmed = confirm()?;
        if disk.disabled()? {
            return Ok(false);
        }
        disk.commit(&current, &bytes)?;
        Ok(true)
    }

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
                || !valid_identifier(s.provider())
                || !providers.insert(s.provider())
                || !agents.insert(s.agent())
            {
                return Err(Error::InvalidData);
            }
        }
        Ok(Self::empty(root, clock, sources, false))
    }

    fn empty(
        root: &Path,
        clock: Arc<dyn Clock>,
        sources: Vec<Arc<dyn Source>>,
        gateway: bool,
    ) -> Self {
        Self {
            disk: Disk::new(root, clock.clone()),
            clock,
            sources,
            gateway,
            writers: Mutex::new(()),
            published: Mutex::new(None),
            changes: watch::channel(()).0,
        }
    }

    /// Build a fresh frame without mutating pinned readers. Only public login facts
    /// can cross generations. Never reuse the old provider settings or credentials.
    pub fn for_gateway(
        root: &Path,
        clock: Arc<dyn Clock>,
        providers: &ProviderSet,
        now: Timestamp,
        previous: Option<&Self>,
    ) -> Option<Self> {
        Self::with_views(root, clock, providers, now, (previous, &[]))
    }

    pub fn with_views(
        root: &Path,
        clock: Arc<dyn Clock>,
        providers: &ProviderSet,
        now: Timestamp,
        (previous, views): (Option<&Self>, &[Arc<dyn Source>]),
    ) -> Option<Self> {
        let sources: Vec<Arc<dyn Source>> = providers
            .providers
            .iter()
            .filter(|p| {
                p.account_only
                    && p.id != "dimagent"
                    && (p.id != codex::ID || codex::eligible(providers))
                    && (p.id != claude::ID || claude::eligible(providers))
            })
            .map(|p| -> Arc<dyn Source> {
                views
                    .iter()
                    .find(|view| view.provider() == p.id)
                    .cloned()
                    .unwrap_or_else(|| Arc::new(StoredSource(p.id.clone())))
            })
            .collect();
        if sources.is_empty() {
            return None;
        }
        let library = Self::empty(root, clock, sources, true);
        let previous = previous.filter(|old| old.disk.root == root && old.gateway);
        let facts = library.gateway_facts(now, previous);
        let prior = previous.map(|old| locked(&old.published));
        library.publish_from(facts, prior.as_deref().and_then(Option::as_ref));
        Some(library)
    }

    fn gateway_facts(&self, now: Timestamp, previous: Option<&Self>) -> Facts {
        let empty = |discovery| Facts {
            discovery,
            digest: None,
            pools: HashMap::new(),
            codex_credentials: Arc::default(),
        };
        match self.disk.disabled() {
            Ok(true) => return empty(Discovery::Disabled),
            Err(_) => return empty(Discovery::SettingsUnavailable),
            Ok(false) => (),
        }
        let (file, discovery) = match self.disk.current() {
            Ok(file) => (file, Discovery::Enabled),
            Err(_) => {
                if let Some(old) =
                    previous.filter(|old| old.disk.root == self.disk.root && old.gateway)
                    && let Some(state) = locked(&old.published).as_ref()
                    && matches!(state.facts.discovery, Discovery::Enabled | Discovery::Stale)
                {
                    let mut facts = state.facts.clone();
                    if facts.discovery == Discovery::Enabled {
                        facts.discovery = Discovery::Stale;
                    }
                    return facts;
                }
                let Ok(backup) = self.disk.backup() else {
                    return empty(Discovery::Unavailable);
                };
                (backup, Discovery::Recovered)
            }
        };
        self.facts(&file.rows, file.bytes.as_deref(), now, discovery)
            .unwrap_or_else(|_| empty(Discovery::Unavailable))
    }

    /// Compare a watcher's disk inputs without changing a pinned request's data.
    /// Custom adapters with external observations should call reload directly.
    pub fn disk_changed(&self) -> Result<bool, Error> {
        let (status, digest) = {
            let slot = locked(&self.published);
            let Some(s) = slot.as_ref() else {
                return Ok(true);
            };
            // A competing or cancelled assembly may have observed the loss
            // of our backup even if identical bytes have since reappeared.
            if s.retired() {
                return Ok(true);
            }
            (s.facts.discovery, s.facts.digest)
        };
        match self.disk.disabled() {
            Err(_) => return Ok(status != Discovery::SettingsUnavailable),
            Ok(true) => return Ok(status != Discovery::Disabled),
            Ok(false) => (),
        }
        Ok(match status {
            Discovery::Disabled | Discovery::SettingsUnavailable => true,
            Discovery::Enabled => digest != fingerprint(self.disk.primary()?.as_deref()),
            Discovery::Unavailable => self.disk.current().is_ok() || self.disk.backup().is_ok(),
            Discovery::Recovered if !self.gateway => {
                let loaded = self.disk.load()?;
                loaded.damaged.is_none() || digest != fingerprint(loaded.bytes.as_deref())
            }
            Discovery::Stale => self.disk.current().is_ok(),
            Discovery::Recovered => {
                self.disk.current().is_ok()
                    || !self
                        .disk
                        .backup()
                        .is_ok_and(|file| digest == fingerprint(file.bytes.as_deref()))
            }
        })
    }

    pub fn saved(self: &Arc<Self>, provider: &str) -> Result<Arc<dyn SavedLogins>, Error> {
        Ok(Arc::new(self.scoped(provider)?))
    }

    fn scoped(self: &Arc<Self>, provider: &str) -> Result<Scoped, Error> {
        Ok(Scoped {
            library: self.clone(),
            source: self.source(provider)?.clone(),
            recovery: locked(&self.published)
                .as_ref()
                .and_then(|state| state.recovery.clone()),
        })
    }

    pub(super) fn renew_codex_home(
        self: &Arc<Self>,
        previous: &SavedLogin,
        credentials: (&RawValue, Option<&str>),
        home: &Path,
        now: Timestamp,
    ) -> Result<(), Error> {
        self.scoped(codex::ID)?
            .renew_record(previous, credentials, Some(home), now)
    }

    fn source(&self, provider: &str) -> Result<&Arc<dyn Source>, Error> {
        self.sources
            .iter()
            .find(|s| s.provider() == provider)
            .ok_or(Error::NotFound)
    }

    fn publish(&self, facts: Facts) {
        self.publish_from(facts, None);
    }

    fn publish_from(&self, facts: Facts, previous: Option<&Published>) {
        let mut slot = locked(&self.published);
        if slot
            .as_ref()
            .is_some_and(|old| !old.retired() && old.facts == facts)
        {
            return;
        }
        let mut recovery =
            (self.gateway && facts.discovery == Discovery::Recovered).then(Recovery::default);
        if let Some(old) = previous.or(slot.as_ref())
            && let Some(token) = &old.recovery
        {
            if recovery.is_some() && !old.retired() && old.facts.digest == facts.digest {
                recovery = Some(token.clone());
            } else {
                token.0.store(true, Ordering::Release);
            }
        }
        *slot = Some(Published {
            facts,
            recovery,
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
                codex_credentials: Arc::default(),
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
        let mut credentials = HashMap::new();
        for source in &self.sources {
            match project(rows, source.as_ref(), now) {
                Ok(logins) => {
                    if source.provider() == codex::ID {
                        credentials =
                            source.codex_credentials(&source_rows(rows, source.as_ref())?);
                    }
                    pools.insert(source.provider().to_owned(), logins);
                }
                Err(_) if self.gateway => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(Facts {
            discovery,
            digest: fingerprint(bytes),
            pools,
            codex_credentials: Arc::new(credentials),
        })
    }

    fn writable(&self) -> Result<Loaded, Error> {
        if self.gateway {
            self.disk.current()
        } else {
            self.disk.load()
        }
    }

    // Both checkout and renewal re-read under logins.json.lock. Public facts
    // retained during an outage never authorize a fallback to older credentials.
    fn generation(&self, file: &Loaded, key: &AccountKey) -> Result<Option<Generation>, Error> {
        if !self.gateway {
            return Ok(None);
        }
        if self.disk.backup_path().is_symlink() {
            return Err(Error::Write);
        }
        let discovery = if file.damaged.is_some() {
            Discovery::Recovered
        } else {
            Discovery::Enabled
        };
        let digest = fingerprint(file.bytes.as_deref()).ok_or(Error::NotFound)?;
        let slot = locked(&self.published);
        let state = slot.as_ref().ok_or(Error::Unavailable)?;
        if state.retired() {
            return Err(Error::Conflict);
        }
        let facts = &state.facts;
        if facts.discovery != discovery || facts.digest != Some(digest) {
            return Err(Error::Conflict);
        }
        if !facts
            .pools
            .get(&key.provider)
            .is_some_and(|rows| rows.iter().any(|row| row.key == *key))
        {
            return Err(Error::NotFound);
        }
        Ok(Some(Generation(discovery, digest, state.recovery.clone())))
    }

    fn write<T>(
        &self,
        now: Timestamp,
        renewal: Option<&SavedLogin>,
        edit: impl FnOnce(&mut Records) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.write_checked(now, (renewal, None), edit, || Ok(()))
    }

    /// Interactive sign-in checks the final seat against the rows read under
    /// this lock. `claim` must atomically win against cancellation, without IO.
    pub(crate) fn sign_in(
        &self,
        provider: &str,
        now: Timestamp,
        prepare: impl FnOnce(&str, &[SavedLogin]) -> Result<(Option<usize>, Box<RawValue>), Error>,
        claim: impl FnOnce() -> Result<(), Error>,
    ) -> Result<AccountKey, Error> {
        let source = self.source(provider)?;
        self.write_checked(
            now,
            (None, Some(source.agent())),
            |rows| {
                let saved = source_rows(rows, source.as_ref())?;
                let (index, record) = prepare(source.agent(), &saved)?;
                let previous = index
                    .map(|i| saved.get(i).ok_or(Error::Conflict))
                    .transpose()?;
                let item = Replacement {
                    previous,
                    record: &record,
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

    fn write_checked<T>(
        &self,
        now: Timestamp,
        (renewal, target): (Option<&SavedLogin>, Option<&str>),
        edit: impl FnOnce(&mut Records) -> Result<T, Error>,
        claim: impl FnOnce() -> Result<(), Error>,
    ) -> Result<T, Error> {
        let _writer = locked(&self.writers);
        self.check()?;
        let _lock = self.disk.lock()?;
        self.check()?;
        let mut loaded = if let Some(old) = renewal {
            let file = self.disk.load()?;
            if self.generation(&file, &old.login.key)? != old.generation {
                return Err(Error::Conflict);
            }
            file
        } else {
            self.writable()?
        };
        let result = edit(&mut loaded.rows)?;
        // A gateway rotation only touches the checked row. Running prepare on
        // the whole file would change even the pools we could not project.
        let rotation = renewal.filter(|_| self.gateway);
        let bytes = if let Some(old) = rotation {
            let source = self.source(&old.login.key.provider)?;
            let original = loaded.bytes.as_deref().ok_or(Error::NotFound)?;
            loaded.rows.encode_rotation(original, source.agent(), old)?
        } else if matches!(target, Some(codex::ID | claude::ID)) {
            loaded.rows.encode_targeted(loaded.bytes.as_deref())?
        } else {
            loaded.rows.encode(&self.sources, now)?
        };
        let facts = self.facts(&loaded.rows, Some(&bytes), now, Discovery::Enabled)?;
        let valid = match rotation {
            Some(old) => facts.pools.contains_key(&old.login.key.provider),
            None => facts.pools.len() == self.sources.len(),
        };
        if !valid {
            return Err(Error::InvalidData);
        }
        self.check()?;
        claim()?;
        self.disk.commit(&loaded, &bytes)?;
        self.publish(facts);
        Ok(result)
    }

    fn preference_target(&self, key: &AccountKey, now: Timestamp) -> Result<Login, Error> {
        self.check()?;
        let loaded = self.writable()?;
        let source = self.source(&key.provider)?;
        project(&loaded.rows, source.as_ref(), now)?
            .into_iter()
            .find(|l| l.key == *key)
            .ok_or(Error::NotFound)
    }

    fn preference(&self, key: AccountKey, setting: Setting, now: Timestamp) -> Result<(), Error> {
        let login = {
            let _writer = locked(&self.writers);
            self.check()?;
            let _lock = self.disk.lock()?;
            self.preference_target(&key, now)?
        };
        // No login lock while waiting for providers. Once the provider revision
        // is locked, verify the ID still maps to the same preference owner and
        // keep it stable through the conditional provider save.
        let confirm = || {
            let writer = locked(&self.writers);
            self.check()?;
            let lock = self.disk.lock()?;
            let current = self.preference_target(&key, now)?;
            if current.agent != login.agent || current.user != login.user {
                return Err(Error::Conflict);
            }
            Ok((writer, lock))
        };
        if preferences::update(&self.disk.root, &login, setting, confirm)? {
            self.changes.send_replace(());
        }
        Ok(())
    }
}

fn fingerprint(bytes: Option<&[u8]>) -> Option<[u8; 32]> {
    bytes.map(|b| Sha256::digest(b).into())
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

struct Scoped {
    library: Arc<Library>,
    recovery: Option<Recovery>,
    source: Arc<dyn Source>,
}
impl Scoped {
    fn renew_record(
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

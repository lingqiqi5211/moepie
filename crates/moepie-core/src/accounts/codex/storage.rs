//! Blocking boundary for a Codex home. Never run this from Source::logins.
mod bookmarks;
use super::{super::disk::Disk, *};
use crate::{clock::SystemClock, logins::Secret, secrets::Error as KeyError};
pub(super) use bookmarks::{Bookmarks, CommittedBookmark};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    sync::Mutex,
};

#[cfg(test)]
#[path = "../../../../../tests/unit-rust/src/private/codex_bookmark_finish.rs"]
mod bookmark_finish_tests;

const SERVICE: &str = "Codex Auth";
const MAX_HOMES: usize = 128;
const MAX_ENTRIES: usize = 8192;
type Items = BTreeMap<PathBuf, String>;
#[derive(Clone, PartialEq, Eq)]
pub(super) enum Target {
    File,
    Key(String),
    Auto(String),
    ReadOnly,
    Unknown,
    Invalid,
    Memory,
}
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub path: PathBuf,
    pub target: Target,
    pub bytes: Option<Vec<u8>>,
    config: Option<Vec<u8>>,
}
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Capture {
    pub entries: Vec<Entry>,
    pub removed: Items,
    pub gone: Items,
    empty_bookmark_homes: BTreeMap<String, PathBuf>,
}
pub(super) struct Written {
    entry: Entry,
    superseded: Option<Vec<u8>>,
}
impl Written {
    pub(super) fn retiring_home(&self, before: &Capture) -> Option<&Path> {
        (self.superseded.is_some() && self.entry.path != before.entries[0].path)
            .then_some(self.entry.path.as_path())
    }
}
impl Entry {
    pub fn auth(&self) -> Result<Option<Auth>, Error> {
        match self.bytes.as_deref() {
            Some(bytes) => Auth::read_local(bytes),
            None => Ok(None),
        }
    }
    pub fn writable(&self) -> bool {
        matches!(self.target, Target::File | Target::Key(_) | Target::Auto(_))
    }
    pub fn unchanged(&self, actual: &Entry) -> bool {
        self.path == actual.path
            && self.config == actual.config
            && self.target == actual.target
            && self.bytes == actual.bytes
    }
}
impl Capture {
    pub(super) fn verify_ownership(&self) -> Result<(), Error> {
        if self.entries.iter().any(|entry| {
            matches!(entry.target, Target::Invalid | Target::Unknown)
                || entry.target == Target::ReadOnly && entry.bytes.is_none()
        }) {
            return Err(Error::Unavailable);
        }
        Ok(())
    }
}

fn directories(path: &Path) -> Result<Vec<PathBuf>, Error> {
    let entries = match fs::read_dir(path) {
        Ok(it) => it,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err(Error::Storage),
    };
    let mut paths = Vec::new();
    for (i, entry) in entries.enumerate() {
        if i >= MAX_ENTRIES {
            return Err(Error::Unavailable);
        }
        let entry = entry.map_err(|_| Error::Storage)?;
        paths.push(entry.path());
    }
    paths.sort();
    Ok(paths)
}
fn is_home(p: &Path) -> bool {
    p.join("auth.json").is_file() || p.join("sessions").is_dir()
}
fn canonical(p: &Path) -> Result<PathBuf, Error> {
    if !p.is_absolute() {
        return Err(Error::Storage);
    }
    match p.canonicalize() {
        Ok(real) => Ok(real),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !p.is_symlink() => {
            let parent = p.parent().ok_or(Error::Storage)?;
            Ok(canonical(parent)?.join(p.file_name().ok_or(Error::Storage)?))
        }
        Err(_) => Err(Error::Storage),
    }
}
fn read(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    if path.is_symlink() {
        return Err(Error::Storage);
    }
    fs_store::read(path).map_err(|_| Error::Storage)
}
fn markers(root: &Path, file: &str) -> Result<Items, Error> {
    match read(&root.join(file))? {
        None => Ok(Items::new()),
        Some(b) => serde_json::from_slice(&b).map_err(|_| Error::Storage),
    }
}
pub(super) const REMOVED: &str = "codex-homes-removed.json";
pub(super) const GONE: &str = "codex-signin-gone.json";
pub(super) fn mark(
    root: &Path,
    file: &str,
    dir: &Path,
    value: Option<String>,
) -> Result<(), Error> {
    let mut items = markers(root, file)?;
    match value {
        Some(v) => {
            items.insert(dir.to_owned(), v);
        }
        None => {
            if items.remove(dir).is_none() {
                return Ok(());
            }
        }
    }
    let bytes = serde_json::to_vec(&items).map_err(|_| Error::Storage)?;
    fs_store::write_atomic(&root.join(file), &bytes, Access::Private).map_err(|_| Error::Storage)
}
#[derive(serde::Deserialize, Default)]
struct Config {
    cli_auth_credentials_store: Option<String>,
    #[serde(default)]
    features: Features,
}
#[derive(serde::Deserialize, Default)]
struct Features {
    secret_auth_storage: Option<bool>,
}
impl Config {
    fn secret_auth_storage(&self) -> bool {
        self.features.secret_auth_storage.unwrap_or(cfg!(windows))
    }
}
fn parse(config: Option<&[u8]>) -> Result<Config, Error> {
    let Some(bytes) = config else {
        return Ok(Config::default());
    };
    toml::from_str(std::str::from_utf8(bytes).map_err(|_| Error::Storage)?)
        .map_err(|_| Error::Storage)
}
fn same_credentials(one: &Auth, other: &Auth) -> bool {
    one.seat == other.seat && one.refresh() == other.refresh() && one.access().0 == other.access().0
}

fn superseded_file(old: &Entry, file: &Path) -> Option<Vec<u8>> {
    let mode = parse(old.config.as_deref())
        .ok()?
        .cli_auth_credentials_store;
    if mode.as_deref() != Some("auto") {
        return None;
    }
    let current = old.auth().ok()??;
    match old.target {
        Target::Auto(_) => old.bytes.clone(),
        Target::Key(_) => {
            let bytes = read(file).ok()??;
            let candidate = Auth::parse(&bytes).ok()?;
            same_credentials(&current, &candidate).then_some(bytes)
        }
        _ => None,
    }
}

fn item(path: &Path) -> Result<String, Error> {
    let hash = format!(
        "{:x}",
        Sha256::digest(path.to_str().ok_or(Error::Storage)?.as_bytes())
    );
    Ok(format!("cli|{}", &hash[..16]))
}
// Security is async, while live assembly and the conditional account writer
// are blocking. Do not nest a runtime or hold a publication mutex during UI.
fn run<T: Send>(future: impl Future<Output = Result<T, KeyError>> + Send) -> Result<T, KeyError> {
    std::thread::scope(|scope| {
        scope
            .spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| KeyError::Unavailable)?
                    .block_on(future)
            })
            .join()
            .map_err(|_| KeyError::Unavailable)?
    })
}
#[derive(Clone)]
struct Cached {
    stamp: Option<String>,
    checked: Timestamp,
    result: Result<Vec<u8>, KeyError>,
}
#[derive(Default)]
struct Slot {
    cached: Option<Cached>,
    started: Option<std::time::Instant>,
}
#[derive(Default)]
struct Item {
    state: Mutex<Slot>,
    ready: std::sync::Condvar,
}
#[derive(Default)]
pub(super) struct Cache(Mutex<HashMap<String, Arc<Item>>>);
impl Cache {
    pub fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear()
    }
    fn lookup(
        &self,
        security: &Arc<Security>,
        key: &str,
        now: Timestamp,
        fresh: bool,
    ) -> Result<Vec<u8>, KeyError> {
        let item = self
            .0
            .lock()
            .map_err(|_| KeyError::Unavailable)?
            .entry(key.into())
            .or_default()
            .clone();
        let mut state = item.state.lock().map_err(|_| KeyError::Unavailable)?;
        let previous = state.cached.clone();
        if !fresh && let Some(old) = &previous {
            let age = now.as_second() - old.checked.as_second();
            let ttl = match old.result {
                Ok(_) | Err(KeyError::Missing) => 10,
                Err(_) => 600,
            };
            if (0..ttl).contains(&age) {
                return old.result.clone();
            }
        }
        // One prompt per item. A waiter can leave after five seconds while
        // the bounded Security command continues. Clearing the map detaches
        // the old item, so a late reply cannot populate a new generation.
        let started = match state.started {
            Some(started) => started,
            None => {
                let started = std::time::Instant::now();
                let pending = item.clone();
                let backend = security.clone();
                let name = key.to_owned();
                state.started = Some(started);
                if std::thread::Builder::new()
                    .spawn(move || {
                        let cached = Self::read(&backend, &name, now, fresh, previous);
                        let mut slot = pending
                            .state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        slot.cached = Some(cached);
                        slot.started = None;
                        pending.ready.notify_all();
                    })
                    .is_err()
                {
                    state.started = None;
                    return Err(KeyError::Unavailable);
                }
                started
            }
        };
        let wait = std::time::Duration::from_secs(5).saturating_sub(started.elapsed());
        let (state, _) = item
            .ready
            .wait_timeout_while(state, wait, |slot| slot.started.is_some())
            .map_err(|_| KeyError::Unavailable)?;
        if state.started.is_some() {
            return Err(KeyError::Timeout);
        }
        state
            .cached
            .as_ref()
            .ok_or(KeyError::Unavailable)?
            .result
            .clone()
    }
    fn read(
        security: &Security,
        key: &str,
        now: Timestamp,
        fresh: bool,
        previous: Option<Cached>,
    ) -> Cached {
        let stamp = run(security.stat(SERVICE, key));
        let result = match &stamp {
            Ok(s)
                if !fresh
                    && previous
                        .as_ref()
                        .is_some_and(|r| r.stamp.as_ref() == Some(s) && r.result.is_ok()) =>
            {
                previous.unwrap().result
            }
            Ok(_) => run(security.find(SERVICE, key)).map(|v| v.0),
            Err(e) => Err(*e),
        };
        Cached {
            stamp: stamp.ok(),
            checked: now,
            result,
        }
    }
}
struct Home {
    path: PathBuf,
    auto_config: Option<Vec<u8>>,
}
impl Home {
    fn standard(dir: &Path) -> Result<Self, Error> {
        Ok(Self {
            path: canonical(dir)?,
            auto_config: None,
        })
    }

    fn supplemental(dir: &Path, bookmarks: &Bookmarks, removed: &Items) -> Option<Self> {
        if bookmarks.homes.is_empty() && removed.is_empty() || !dir.is_dir() {
            return None;
        }
        // Only compare the canonical path obtained from the existing scan.
        let path = canonical(dir).ok()?;
        if !bookmarks.homes.contains_key(&path)
            && !removed.get(&path).is_some_and(|digest| {
                digest.len() == 64 && digest.bytes().all(|c| c.is_ascii_hexdigit())
            })
        {
            return None;
        }
        let config = read(&path.join("config.toml")).ok()??;
        let settings = parse(Some(&config)).ok()?;
        (settings.cli_auth_credentials_store.as_deref() == Some("auto")
            && !settings.secret_auth_storage())
        .then_some(Self {
            path,
            auto_config: Some(config),
        })
    }
}

impl Codex {
    fn homes(&self, bookmarks: &Bookmarks, removed: &Items) -> Result<Vec<Home>, Error> {
        let mut paths = vec![Home::standard(&self.main)?];
        let mut add = |home: Home| -> Result<(), Error> {
            if !paths.iter().any(|known| known.path == home.path) {
                if paths.len() >= MAX_HOMES {
                    return Err(Error::Unavailable);
                }
                paths.push(home);
            }
            Ok(())
        };
        let supplemental = |dir: &Path| {
            self.security.as_ref()?;
            Home::supplemental(dir, bookmarks, removed)
        };
        let mut roots = vec![self.home.as_path()];
        if let Some(p) = self.main.parent()
            && p != self.home
        {
            roots.push(p)
        }
        for root in roots {
            for dir in directories(root)? {
                if !dir.file_name().is_some_and(|name| {
                    name.to_string_lossy()
                        .trim_start_matches('.')
                        .to_lowercase()
                        .starts_with("codex")
                }) || !dir.is_dir()
                {
                    continue;
                }
                if is_home(&dir) {
                    add(Home::standard(&dir)?)?;
                    continue;
                }
                if let Some(home) = supplemental(&dir) {
                    add(home)?;
                }
                for sub in directories(&dir)? {
                    if is_home(&sub) {
                        add(Home::standard(&sub)?)?;
                    } else if let Some(home) = supplemental(&sub) {
                        add(home)?;
                    }
                }
            }
        }
        Ok(paths)
    }
    fn read_entry(&self, path: PathBuf, now: Timestamp, fresh: bool) -> Result<Entry, Error> {
        self.read_home(
            Home {
                path,
                auto_config: None,
            },
            now,
            fresh,
        )
    }

    fn read_home(&self, home: Home, now: Timestamp, fresh: bool) -> Result<Entry, Error> {
        let Home { path, auto_config } = home;
        let config = match auto_config {
            Some(bytes) => Some(bytes),
            None => read(&path.join("config.toml"))?,
        };
        let file = || read(&path.join("auth.json"));
        let settings = parse(config.as_deref());
        let mode = settings
            .as_ref()
            .map(|s| s.cli_auth_credentials_store.as_deref().unwrap_or("file"))
            .unwrap_or("invalid");
        let secret = settings.as_ref().is_ok_and(|s| s.secret_auth_storage());
        let (target, bytes) = match mode {
            "" | "file" => (Target::File, file()?),
            "ephemeral" => (Target::Memory, None),
            "keyring" | "auto" if !secret && self.security.is_some() => {
                let key = item(&path)?;
                let backend = self.security.as_ref().ok_or(Error::Unavailable)?;
                match self.cache.lookup(backend, &key, now, fresh) {
                    Ok(b) => (Target::Key(key), Some(b)),
                    Err(KeyError::Missing) if mode == "auto" => (Target::Auto(key), file()?),
                    Err(KeyError::Missing) => (Target::Key(key), None),
                    Err(_) if mode == "auto" => (Target::Unknown, file()?),
                    Err(_) => (Target::Unknown, None),
                }
            }
            "auto" => (Target::ReadOnly, file()?),
            "keyring" => (Target::Unknown, None),
            _ => (Target::Invalid, file()?),
        };
        Ok(Entry {
            path,
            target,
            bytes,
            config,
        })
    }
    pub(super) fn undo(&self, written: &Written, old: &Entry, now: Timestamp) -> Result<(), Error> {
        let written = &written.entry;
        // Auto can promote a file fallback to a new item. Remove only that
        // exact item. The file it covered must still be the one we observed.
        if let (Target::Auto(_), Target::Key(key)) = (&old.target, &written.target) {
            if read(&old.path.join("auth.json"))? != old.bytes
                || !written.unchanged(&self.read_entry(written.path.clone(), now, true)?)
            {
                return Err(Error::Conflict);
            }
            let security = self.security.as_ref().ok_or(Error::Unavailable)?;
            run(security.remove(SERVICE, key)).map_err(|_| Error::Storage)?;
            self.cache.clear();
        } else {
            self.write_to(written, old.bytes.as_deref(), now, true)?;
        }
        if !old.unchanged(&self.read_entry(old.path.clone(), now, true)?) {
            return Err(Error::Conflict);
        }
        Ok(())
    }
    pub(super) fn sign_out(&self, old: &Entry, now: Timestamp) -> Result<(), Error> {
        if let Target::Key(key) = &old.target {
            return self.sign_out_key(old, key, now);
        }
        self.replace(old, None, now).map(drop)
    }

    fn sign_out_key(&self, old: &Entry, key: &str, now: Timestamp) -> Result<(), Error> {
        let file = old.path.join("auth.json");
        let mode = parse(old.config.as_deref())?.cli_auth_credentials_store;
        let auto = mode.as_deref() == Some("auto");
        let fallback = if auto { read(&file)? } else { None };
        if let Some(bytes) = &fallback {
            let current = old.auth()?.ok_or(Error::Conflict)?;
            let candidate = Auth::parse(bytes).map_err(|_| Error::Conflict)?;
            if !same_credentials(&current, &candidate) {
                return Err(Error::Conflict);
            }
        }
        let file_unchanged = || -> Result<bool, Error> { Ok(!auto || read(&file)? == fallback) };
        if canonical(&old.path)? != old.path
            || !old.unchanged(&self.read_entry(old.path.clone(), now, true)?)
            || !file_unchanged()?
        {
            return Err(Error::Conflict);
        }
        // Remove the verified item first and recheck both locations after the prompt.
        let security = self.security.as_ref().ok_or(Error::Unavailable)?;
        let removed = run(security.remove(SERVICE, key));
        self.cache.clear();
        let after = self
            .read_entry(old.path.clone(), now, true)
            .map_err(|_| Error::Recovery)?;
        if !file_unchanged().map_err(|_| Error::Recovery)?
            || !canonical(&old.path).is_ok_and(|path| path == old.path)
        {
            return Err(Error::Recovery);
        }
        if removed.is_err() {
            return Err(if old.unchanged(&after) {
                Error::Storage
            } else {
                Error::Recovery
            });
        }
        let gone = if auto {
            matches!(&after.target, Target::Auto(actual) if actual == key)
                && after.bytes == fallback
        } else {
            after.target == old.target && after.bytes.is_none()
        };
        if after.config != old.config || !gone {
            return Err(Error::Recovery);
        }
        if fallback.is_some() {
            fs::remove_file(file).map_err(|_| Error::Recovery)?;
        }
        Ok(())
    }
    pub(super) fn capture(
        &self,
        root: &Path,
        now: Timestamp,
        fresh: bool,
    ) -> Result<Capture, Error> {
        Self::allowed(root)?;
        let bookmarks = match &self.security {
            Some(_) => Bookmarks::load(root),
            None => Bookmarks::default(),
        };
        self.capture_homes(root, &bookmarks, now, fresh)
    }

    pub(super) fn capture_homes(
        &self,
        root: &Path,
        bookmarks: &Bookmarks,
        now: Timestamp,
        fresh: bool,
    ) -> Result<Capture, Error> {
        let removed = markers(root, REMOVED)?;
        let gone = markers(root, GONE)?;
        let homes = self.homes(bookmarks, &removed)?;
        let mut entries = Vec::with_capacity(homes.len());
        let mut empty_bookmark_homes = BTreeMap::new();
        for home in homes {
            let supplemental = home.auto_config.is_some();
            let entry = self.read_home(home, now, fresh)?;
            if supplemental
                && entry.bytes.is_none()
                && matches!(entry.target, Target::Auto(_))
                && let Some(ids) = bookmarks.homes.get(&entry.path)
            {
                empty_bookmark_homes.extend(ids.iter().map(|id| (id.clone(), entry.path.clone())));
            }
            entries.push(entry);
        }
        Ok(Capture {
            entries,
            removed,
            gone,
            empty_bookmark_homes,
        })
    }

    pub(super) fn capture_after_saving(
        &self,
        root: &Path,
        before: &Capture,
        saved: &SavedLogin,
        now: Timestamp,
    ) -> Result<Capture, Error> {
        if !before
            .empty_bookmark_homes
            .contains_key(&saved.login.key.id)
        {
            return self.capture(root, now, true);
        }
        Self::allowed(root)?;
        let disk = Disk::new(root, Arc::new(SystemClock));
        let file = disk.current()?;
        let change = CommittedBookmark::Outgoing(saved);
        change.check(&file, None)?;
        let mut bookmarks = Bookmarks::from_loaded(&file);
        bookmarks.retain_previous_home(before, change.key());
        let capture = self.capture_homes(root, &bookmarks, now, true)?;
        if disk.primary()? != file.bytes {
            return Err(Error::Conflict);
        }
        Ok(capture)
    }

    pub(super) fn replace(
        &self,
        old: &Entry,
        data: Option<&[u8]>,
        now: Timestamp,
    ) -> Result<Written, Error> {
        self.write_to(old, data, now, false)
    }
    pub(super) fn write_to(
        &self,
        old: &Entry,
        data: Option<&[u8]>,
        now: Timestamp,
        in_place: bool,
    ) -> Result<Written, Error> {
        if !old.writable()
            || canonical(&old.path)? != old.path
            || !old.unchanged(&self.read_entry(old.path.clone(), now, true)?)
        {
            return Err(Error::Conflict);
        }
        let file = old.path.join("auth.json");
        let superseded = data.and_then(|_| superseded_file(old, &file));
        let write_file = || {
            match data {
                Some(b) => fs_store::write_atomic(&file, b, Access::Private),
                None => fs::remove_file(&file),
            }
            .map_err(|_| Error::Storage)
        };
        match &old.target {
            Target::File => write_file()?,
            Target::Auto(_) if in_place || data.is_none() => write_file()?,
            Target::Key(key) | Target::Auto(key) => {
                let backend = self.security.as_ref().ok_or(Error::Unavailable)?;
                let result = match data {
                    Some(b) => run(backend.put(SERVICE, key, &Secret(b.to_vec()))),
                    None => run(backend.remove(SERVICE, key)),
                };
                self.cache.clear();
                if result.is_err() {
                    if !matches!(old.target, Target::Auto(_))
                        || !old.unchanged(&self.read_entry(old.path.clone(), now, true)?)
                    {
                        return Err(Error::Storage);
                    }
                    write_file()?;
                }
            }
            _ => return Err(Error::Conflict),
        }
        let after = self.read_entry(old.path.clone(), now, true)?;
        if after.config != old.config
            || after.bytes.as_deref() != data
            || (in_place && after.target != old.target)
        {
            return Err(Error::Conflict);
        }
        let superseded = superseded.filter(|_| matches!(after.target, Target::Key(_)));
        Ok(Written {
            entry: after,
            superseded,
        })
    }

    /// Call only after every credential needed for recovery is durably saved.
    pub(super) fn finish_write(
        &self,
        written: Written,
        (root, before): (&Path, &Capture),
        now: Timestamp,
        bookmark: Option<CommittedBookmark<'_>>,
    ) -> Result<(), Error> {
        let Some(superseded) = written.superseded else {
            return Ok(());
        };
        Self::allowed(root)?;
        let bookmark = bookmark.ok_or(Error::Conflict)?;
        let disk = Disk::new(root, Arc::new(SystemClock));
        let committed = disk.current()?;
        let entry = written.entry;
        let main = &before.entries[0].path;
        bookmark.check(&committed, Some(&entry))?;
        let mut bookmarks = Bookmarks::from_loaded(&committed);
        if canonical(&entry.path)? != entry.path
            || entry.path != *main && !bookmarks.homes.contains_key(&entry.path)
        {
            return Err(Error::Conflict);
        }
        let previous_home = bookmarks.retain_previous_home(before, bookmark.key());
        let homes = self.homes(&bookmarks, &markers(root, REMOVED)?)?;
        if homes
            .iter()
            .map(|home| &home.path)
            .ne(before.entries.iter().map(|old| &old.path))
        {
            return Err(Error::Conflict);
        }
        for (home, old) in homes.into_iter().zip(&before.entries) {
            let expected = if home.path == entry.path {
                &entry
            } else if previous_home == Some(home.path.as_path()) {
                old
            } else {
                continue;
            };
            if canonical(&home.path)? != home.path
                || (home.auto_config.is_some()
                    && read(&home.path.join("config.toml"))? != home.auto_config)
                || !expected.unchanged(&self.read_home(home, now, true)?)
            {
                return Err(Error::Conflict);
            }
        }
        let file = entry.path.join("auth.json");
        if disk.primary()? != committed.bytes
            || read(&file)?.as_deref() != Some(superseded.as_slice())
        {
            return Err(Error::Conflict);
        }
        fs::remove_file(file).map_err(|_| Error::Storage)
    }
}

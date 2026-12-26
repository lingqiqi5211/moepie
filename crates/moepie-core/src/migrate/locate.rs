use super::*;
use std::{fs, io::ErrorKind, path::Component};

pub(super) fn regular(meta: &fs::Metadata) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(Error::Conflict);
        }
    }
    if meta.is_file() || meta.is_dir() {
        Ok(())
    } else {
        Err(Error::Conflict)
    }
}

pub(super) fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            regular(&meta)?;
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn validate(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path.file_name().is_none()
        || path.components().any(|x| x == Component::ParentDir)
    {
        return Err(Error::Environment);
    }
    let mut part = PathBuf::new();
    for c in path.components() {
        part.push(c);
        if matches!(c, Component::Normal(_)) && exists(&part)? && !part.is_dir() {
            return Err(Error::Conflict);
        }
    }
    Ok(())
}

pub(super) fn sibling(root: &Path, suffix: &str) -> Result<PathBuf> {
    let mut name = root.file_name().ok_or(Error::Environment)?.to_owned();
    name.push(suffix);
    Ok(root.with_file_name(name))
}

pub(super) fn journal(root: &Path) -> Result<PathBuf> {
    sibling(root, ".moepie-upgrade.json")
}

/// Any of these shows that a folder is ours.
const FILES: [&str; 15] = [
    "providers.json",
    "settings.json",
    "logins.json",
    "usage.jsonl",
    "caller-keys.json",
    "moepie-upgraded.json",
    "plugins.json",
    "library.json",
    "usage-others",
    "profiles.json",
    "stash.json",
    "plugin-auth.json",
    "providers.json.bak",
    "settings.json.bak",
    "caller-keys.json.bak",
];

fn populated(root: &Path) -> Result<bool> {
    validate(root)?;
    if exists(&journal(root)?)? {
        return Ok(true);
    }
    for name in FILES {
        if exists(&root.join(name))? {
            return Ok(true);
        }
    }
    current_files(root)
}

const CURRENT_FILES: [&str; 2] = ["v2/gateway.json", "v2/providers.json"];

fn current_files(root: &Path) -> Result<bool> {
    validate(&root.join("v2"))?;
    for name in CURRENT_FILES {
        match fs::symlink_metadata(root.join(name)) {
            Ok(meta) => {
                regular(&meta)?;
                if meta.is_file() {
                    return Ok(true);
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(false)
}

/// The narrower test 0.1.17 used to decide which of two trees wins.
/// A published upgrade and an interrupted rename must stay discoverable.
fn shared_data(root: &Path) -> Result<bool> {
    validate(root)?;
    if exists(&journal(root)?)? {
        return Ok(true);
    }
    for name in [
        "providers.json",
        "logins.json",
        "settings.json",
        engine::MARK,
    ] {
        let file = root.join(name);
        if exists(&file)? && file.is_file() {
            return Ok(true);
        }
    }
    current_files(root)
}

fn shared_folder(home: &Path, base: &Path) -> bool {
    let mut places = vec![home.to_owned()];
    places.extend(["Downloads", "Desktop", "Documents"].map(|name| home.join(name)));
    if cfg!(target_os = "macos") {
        places.extend([home.join("Applications"), "/Applications".into()]);
    }
    let clean = |path: &Path| path.components().collect::<PathBuf>();
    let base = clean(base);
    places
        .iter()
        .any(|p| clean(p).as_os_str().eq_ignore_ascii_case(base.as_os_str()))
}

/// Anything may be called `data`. A file or an unrelated folder says nothing,
/// and our own folder behind a link cannot be upgraded.
fn beside_data(data: &Path) -> Result<bool> {
    let plain = match fs::symlink_metadata(data) {
        Ok(meta) => meta.is_dir() && regular(&meta).is_ok(),
        // Also absent for a moment during a rollback.
        Err(e) if e.kind() == ErrorKind::NotFound => true,
        Err(e) => return Err(e.into()),
    };
    if plain || exists(&journal(data)?)? {
        return populated(data);
    }
    if FILES
        .iter()
        .chain(&CURRENT_FILES)
        .any(|name| data.join(name).exists())
    {
        return Err(Error::Conflict);
    }
    Ok(false)
}

/// 0.1.x keeps the record of a finished move until its result was shown. A
/// record that cannot be read counts as a move that is still going on.
fn moving(base: &Path) -> Result<bool> {
    #[derive(serde::Deserialize)]
    struct Move {
        version: u32,
        state: String,
    }
    let path = base.join("moepie-data-migration.json");
    if !exists(&path)? {
        return Ok(false);
    }
    let over = serde_json::from_slice::<Move>(&fs::read(path)?)
        .is_ok_and(|m| m.version == 1 && matches!(m.state.as_str(), "complete" | "failed"));
    Ok(!over)
}

#[derive(serde::Deserialize)]
struct Pointer {
    version: u32,
    mode: String,
}

impl Locate for Environment {
    fn locate(&self) -> Result<Option<PathBuf>> {
        let (path, present) = self.selection(|| {})?;
        Ok(present.then_some(path))
    }
}

impl Environment {
    /// The selected location even on first use. Never creates the directory.
    pub fn data_root(&self) -> Result<PathBuf> {
        self.selection(|| {}).map(|(root, _)| root)
    }

    pub(super) fn selection(&self, ignored: impl FnOnce()) -> Result<(PathBuf, bool)> {
        for path in [&self.home, &self.app_data, &self.config, &self.beside]
            .into_iter()
            .chain(self.docker.as_ref())
        {
            validate(path)?;
        }
        let base = &self.beside;
        if moving(base)? {
            return Err(Error::Moving);
        }
        let portable = base.join("data");
        let config = self.docker.as_ref().unwrap_or(&self.config);
        let installed = config.join("moepie");
        let old = config.join("magpie");
        let pointer = base.join("moepie-data.json");
        if exists(&pointer)? {
            let ptr: Pointer =
                serde_json::from_slice(&fs::read(pointer)?).map_err(|_| Error::Pointer)?;
            let target = match (ptr.version, ptr.mode.as_str()) {
                (1, "portable") => portable,
                (1, "installed") => installed,
                _ => return Err(Error::Pointer),
            };
            return if populated(&target)? {
                Ok((target, true))
            } else if target.is_dir() {
                Ok((target, false))
            } else {
                Err(Error::Pointer)
            };
        }
        let marker = base.join(".portable");
        if exists(&marker)? && marker.is_file() {
            let present = populated(&portable)?;
            return Ok((portable, present));
        }
        // In a folder that every download or app shares, installed data wins.
        let shared = shared_folder(&self.home, base);
        if beside_data(&portable)? {
            if !shared
                || exists(&journal(&portable)?)?
                || (shared_data(&portable)? && !shared_data(&installed)?)
            {
                return Ok((portable, true));
            }
        } else if !shared
            && matches!(fs::symlink_metadata(&portable), Ok(meta) if meta.is_dir() && regular(&meta).is_ok())
        {
            // An empty directory is the documented opt-in. Never initialize
            // another program's nonempty folder on its name alone.
            // A first launch creates its runtime gate before it creates the
            // stores. A racing launcher must still contend for this directory.
            if fs::read_dir(&portable)?.next().transpose()?.is_none()
                || exists(&portable.join(engine::RUNTIME))?
            {
                return Ok((portable, false));
            }
            ignored();
        }
        for target in [&installed, &old] {
            if populated(target)? {
                return Ok((target.clone(), true));
            }
        }
        Ok((installed, false))
    }
}

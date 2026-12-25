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

fn populated(root: &Path) -> Result<bool> {
    validate(root)?;
    if exists(&journal(root)?)? {
        return Ok(true);
    }
    for name in [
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
    ] {
        if exists(&root.join(name))? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(serde::Deserialize)]
struct Pointer {
    version: u32,
    mode: String,
}

impl Locate for Environment {
    fn locate(&self) -> Result<Option<PathBuf>> {
        for path in [&self.home, &self.app_data, &self.config, &self.beside]
            .into_iter()
            .chain(self.docker.as_ref())
        {
            validate(path)?;
        }
        let base = &self.beside;
        if exists(&base.join("moepie-data-migration.json"))? {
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
                Ok(Some(target))
            } else if target.is_dir() {
                Ok(None)
            } else {
                Err(Error::Pointer)
            };
        }
        if exists(&base.join(".portable"))? {
            return Ok(populated(&portable)?.then_some(portable));
        }
        let shared = [
            self.home.clone(),
            self.home.join("Downloads"),
            self.home.join("Desktop"),
            self.home.join("Documents"),
            self.home.join("Applications"),
            PathBuf::from("/Applications"),
        ]
        .iter()
        .any(|p| {
            p.to_string_lossy()
                .eq_ignore_ascii_case(&base.to_string_lossy())
        });
        let has_portable = populated(&portable)?;
        if has_portable && !shared {
            return Ok(Some(portable));
        }
        for target in [installed, old] {
            if populated(&target)? {
                return Ok(Some(target));
            }
        }
        Ok(has_portable.then_some(portable))
    }
}

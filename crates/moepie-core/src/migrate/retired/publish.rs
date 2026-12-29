use super::{AUTH, GROK_HOME, LOGINS, PLUGINS, Plan, STATE, proof};
use crate::migrate::{Error, Progress, Result, engine, locate, tree};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path};

const GROK_AUTH: &str = "auth.json";

fn grok_home(name: &str) -> bool {
    name.strip_prefix(GROK_HOME)
        .is_some_and(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn grok_proof(root: &Path, name: &str) -> Result<Option<String>> {
    let home = root.join(name);
    locate::validate(&home)?;
    if !locate::exists(&home)? {
        return Ok(None);
    }
    if fs::read_dir(&home)?.count() != 1 {
        return Err(Error::Conflict);
    }
    proof(&home, GROK_AUTH)?.map(Some).ok_or(Error::Conflict)
}

const FILES: [(&str, &str, &str); 4] = [
    (PLUGINS, "retired.plugins.before", "retired.plugins.after"),
    (LOGINS, "retired.logins.before", "retired.logins.after"),
    (AUTH, "retired.auth.before", "retired.auth.after"),
    (STATE, "retired.state.before", "retired.state.after"),
];

#[cfg(windows)]
pub(super) fn protected_file(root: &Path) -> Result<Option<&'static str>> {
    for (name, _, _) in FILES {
        let path = root.join(name);
        if locate::exists(&path)? && fs::metadata(path)?.permissions().readonly() {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

#[derive(Deserialize, Serialize)]
struct File {
    previous: Option<String>,
    next: String,
}

#[derive(Default, Deserialize, Serialize)]
pub(in crate::migrate) struct Publication(BTreeMap<String, File>);

impl Plan {
    /// Hold both generations in private staging. Publish only after recording
    /// their identities in the T1 journal. This body is also used on retry.
    pub(in crate::migrate) fn stage(
        &self,
        source: &Path,
        work: &Path,
        progress: &dyn Progress,
    ) -> Result<Publication> {
        let mut publication = Publication::default();
        if self.files.is_empty() {
            return Ok(publication);
        }
        #[cfg(windows)]
        if protected_file(source)?.is_some() {
            return Err(Error::Conflict);
        }
        let next = work.join("retired-next");
        let previous = work.join("retired-previous");
        tree::directory(&next, progress)?;
        tree::directory(&previous, progress)?;
        tree::directory(&next.join("v2"), progress)?;
        tree::directory(&previous.join("v2"), progress)?;
        for (name, bytes) in &self.grok_homes {
            let home = next.join(name);
            tree::directory(&home, progress)?;
            tree::put(&home.join(GROK_AUTH), bytes, progress)?;
            publication.0.insert(
                name.clone(),
                File {
                    previous: None,
                    next: grok_proof(&next, name)?.ok_or(Error::Verify)?,
                },
            );
        }
        for (name, bytes) in &self.files {
            let old = proof(source, name)?;
            if old.is_some() {
                copy(&source.join(name), &previous.join(name), progress)?;
            }
            let staged = next.join(name);
            tree::put(&staged, bytes, progress)?;
            publication.0.insert(
                (*name).into(),
                File {
                    previous: old,
                    next: tree::hash(&staged)?,
                },
            );
        }
        Ok(publication)
    }
}

impl Publication {
    pub(in crate::migrate) fn empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(in crate::migrate) fn hashes(&self) -> BTreeMap<&Path, &str> {
        self.0
            .iter()
            .filter(|(name, _)| !name.starts_with("v2/"))
            .map(|(name, file)| (Path::new(name), file.next.as_str()))
            .collect()
    }

    pub(in crate::migrate) fn apply(
        &self,
        root: &Path,
        work: &Path,
        progress: &dyn Progress,
    ) -> Result<()> {
        let staged = work.join("retired-next");
        for (name, file) in self.0.iter().filter(|(name, _)| grok_home(name)) {
            if grok_proof(root, name)?.is_some()
                || grok_proof(&staged, name)?.as_ref() != Some(&file.next)
            {
                return Err(Error::Conflict);
            }
            progress.checkpoint("retired.grok.before")?;
            tree::rename(&staged.join(name), &root.join(name), progress)?;
            progress.checkpoint("retired.grok.after")?;
        }
        for (name, before, after) in FILES {
            let Some(file) = self.0.get(name) else {
                continue;
            };
            if proof(root, name)? != file.previous
                || proof(&staged, name)?.as_ref() != Some(&file.next)
            {
                return Err(Error::Conflict);
            }
            progress.checkpoint(before)?;
            tree::atomic(&root.join(name), &fs::read(staged.join(name))?, progress)?;
            if proof(root, name)?.as_ref() != Some(&file.next) {
                return Err(Error::Verify);
            }
            progress.checkpoint(after)?;
        }
        Ok(())
    }
}

fn copy(from: &Path, to: &Path, progress: &dyn Progress) -> Result<()> {
    let permissions = fs::metadata(from)?.permissions();
    #[cfg(windows)]
    if permissions.readonly() {
        return Err(Error::Conflict);
    }
    tree::stream(from, to, progress)?;
    fs::set_permissions(to, permissions)?;
    Ok(())
}

pub(in crate::migrate) fn undo(
    publication: &Publication,
    root: &Path,
    previous: &Path,
    work: &Path,
    progress: &dyn Progress,
) -> Result<()> {
    for (name, _, _) in FILES.into_iter().rev() {
        let Some(file) = publication.0.get(name) else {
            continue;
        };
        let actual = proof(root, name)?;
        if actual == file.previous {
            continue;
        }
        if actual.as_ref() != Some(&file.next) || proof(previous, name)? != file.previous {
            return Err(Error::Recovery);
        }
        let dest = root.join(name);
        locate::validate(dest.parent().ok_or(Error::Recovery)?)?;
        if file.previous.is_some() {
            if !locate::exists(work)? {
                tree::directory(work, progress)?;
            }
            // Recreate the backup in private staging, including mode and
            // mtime, before a single replacement publishes it.
            let temp = work.join("retired-restore");
            engine::remove(&temp, progress)?;
            copy(&previous.join(name), &temp, progress)?;
            progress.checkpoint("retired.restore.before")?;
            fs::rename(&temp, &dest)?;
            tree::sync_parent(&dest)?;
            tree::sync_parent(&temp)?;
            progress.checkpoint("retired.restore.after")?;
        } else {
            engine::remove(&dest, progress)?;
        }
    }
    for (name, file) in publication.0.iter().filter(|(name, _)| grok_home(name)) {
        if let Some(actual) = grok_proof(root, name)? {
            if actual != file.next {
                return Err(Error::Recovery);
            }
            if !locate::exists(work)? {
                tree::directory(work, progress)?;
            }
            let leaf = name.strip_prefix("v2/").ok_or(Error::Recovery)?;
            tree::rename(&root.join(name), &work.join(leaf), progress)?;
        }
    }
    Ok(())
}

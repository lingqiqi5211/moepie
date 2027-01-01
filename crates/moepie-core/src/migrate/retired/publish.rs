use super::{AUTH, GROK_HOME, LOGINS, PLUGINS, Plan, STATE, hash_bytes, proof};
use crate::{
    fs_store::{self, Access},
    migrate::{Error, Progress, Result, engine, locate, tree},
};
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
                    next: hash_bytes(bytes),
                },
            );
        }
        for (name, bytes) in &self.files {
            let old = self.previous.get(name).ok_or(Error::Verify)?;
            if proof(source, name)? != *old {
                return Err(Error::Conflict);
            }
            if old.is_some() {
                copy(&source.join(name), &previous.join(name), progress)?;
                if proof(&previous, name)? != *old {
                    return Err(Error::Conflict);
                }
            }
            tree::put(&next.join(name), bytes, progress)?;
            publication.0.insert(
                (*name).into(),
                File {
                    previous: old.clone(),
                    next: hash_bytes(bytes),
                },
            );
        }
        // Finish staging before recording a transaction that recovery might undo.
        for (name, file) in &publication.0 {
            if live_proof(source, name)? != file.previous {
                return Err(Error::Conflict);
            }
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
            progress.checkpoint("retired.grok.before")?;
            publish_grok(root, &staged, name, file)?;
            progress.checkpoint("retired.grok.after")?;
        }
        for (name, before, after) in FILES {
            let Some(file) = self.0.get(name) else {
                continue;
            };
            progress.checkpoint(before)?;
            publish_file(root, &staged, name, file, progress)?;
            progress.checkpoint(after)?;
        }
        Ok(())
    }
}

fn live_proof(root: &Path, name: &str) -> Result<Option<String>> {
    if grok_home(name) {
        grok_proof(root, name)
    } else {
        proof(root, name)
    }
}

fn publish_file(
    root: &Path,
    staged: &Path,
    name: &str,
    file: &File,
    progress: &dyn Progress,
) -> Result<()> {
    let path = staged.join(name);
    if !locate::exists(&path)? {
        return Err(Error::Conflict);
    }
    let bytes = fs::read(path)?;
    if hash_bytes(&bytes) != file.next {
        return Err(Error::Conflict);
    }
    let dest = root.join(name);
    progress.checkpoint("atomic.before")?;
    if proof(root, name)? != file.previous {
        return Err(Error::Conflict);
    }
    // Use the normal atomic writer so the replacement is created in the
    // destination directory, with that directory's permissions on Windows.
    fs_store::write_atomic(&dest, &bytes, Access::Private)?;
    tree::sync_parent(&dest)?;
    progress.checkpoint("atomic.after")?;
    if proof(root, name)?.as_ref() != Some(&file.next) {
        return Err(Error::Verify);
    }
    Ok(())
}

fn publish_grok(root: &Path, staged: &Path, name: &str, file: &File) -> Result<()> {
    if grok_proof(staged, name)?.as_ref() != Some(&file.next)
        || grok_proof(root, name)? != file.previous
    {
        return Err(Error::Conflict);
    }
    replace(&staged.join(name), &root.join(name))?;
    if grok_proof(root, name)?.as_ref() != Some(&file.next) {
        return Err(Error::Verify);
    }
    Ok(())
}

fn replace(from: &Path, to: &Path) -> Result<()> {
    fs::rename(from, to)?;
    tree::sync_parent(to)?;
    tree::sync_parent(from)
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
    let mut conflict = false;
    for (name, _, _) in FILES.into_iter().rev() {
        let Some(file) = publication.0.get(name) else {
            continue;
        };
        match restore_file(root, previous, work, (name, file), progress) {
            Err(Error::Recovery | Error::Conflict) => conflict = true,
            result => result?,
        }
    }
    for (name, file) in publication.0.iter().filter(|(name, _)| grok_home(name)) {
        match restore_grok(root, work, name, file, progress) {
            Err(Error::Recovery | Error::Conflict) => conflict = true,
            result => result?,
        }
    }
    if conflict {
        return Err(Error::Recovery);
    }
    Ok(())
}

fn restore_file(
    root: &Path,
    previous: &Path,
    work: &Path,
    (name, file): (&str, &File),
    progress: &dyn Progress,
) -> Result<()> {
    let actual = proof(root, name)?;
    if actual == file.previous {
        return Ok(());
    }
    if actual.as_ref() != Some(&file.next) || proof(previous, name)? != file.previous {
        return Err(Error::Recovery);
    }
    let dest = root.join(name);
    locate::validate(dest.parent().ok_or(Error::Recovery)?)?;
    if file.previous.is_some() {
        if !locate::exists(work)? {
            tree::work_directory(work, root, progress)?;
        }
        // Recreate the backup in private staging, including mode and mtime.
        let temp = work.join("retired-restore");
        engine::remove(&temp, progress)?;
        copy(&previous.join(name), &temp, progress)?;
        progress.checkpoint("retired.restore.before")?;
        if proof(work, "retired-restore")? != file.previous
            || proof(root, name)?.as_ref() != Some(&file.next)
        {
            return Err(Error::Recovery);
        }
        replace(&temp, &dest)?;
        progress.checkpoint("retired.restore.after")?;
    } else {
        progress.checkpoint("remove.before")?;
        if proof(root, name)?.as_ref() != Some(&file.next) {
            return Err(Error::Recovery);
        }
        fs::remove_file(&dest)?;
        tree::sync_parent(&dest)?;
        progress.checkpoint("remove.after")?;
    }
    Ok(())
}

fn restore_grok(
    root: &Path,
    work: &Path,
    name: &str,
    file: &File,
    progress: &dyn Progress,
) -> Result<()> {
    // A successful publication moves the staged directory out of work.
    // While it is still there, a live directory belongs to another writer.
    let Some(actual) = grok_proof(root, name)? else {
        return Ok(());
    };
    if actual != file.next || locate::exists(&work.join("retired-next").join(name))? {
        return Err(Error::Recovery);
    }
    if !locate::exists(work)? {
        tree::work_directory(work, root, progress)?;
    }
    let leaf = name.strip_prefix("v2/").ok_or(Error::Recovery)?;
    let discard = work.join(leaf);
    progress.checkpoint("rename.before")?;
    if locate::exists(&discard)? || grok_proof(root, name)?.as_ref() != Some(&file.next) {
        return Err(Error::Recovery);
    }
    replace(&root.join(name), &discard)?;
    progress.checkpoint("rename.after")
}

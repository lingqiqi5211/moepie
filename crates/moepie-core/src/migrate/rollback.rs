use super::{
    engine::{
        CREDENTIALS, GUARDS, MARK, PENDING, Receipt, Transaction, adjacent, cleanup, json, load,
        remove,
    },
    locate::{exists, validate},
    tree::{self, Manifest},
    *,
};
use crate::{
    fs_store::{self, Access, AppendFile},
    usage::SqliteLedger,
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::Component,
};

const LOG: &str = "usage.jsonl";

fn saved_startup(snapshot: &Path, receipt: &Receipt) -> Result<Vec<u8>> {
    let path = snapshot.join("startup.json");
    if !exists(&path)? || tree::hash(&path)? != receipt.startup_hash {
        return Err(Error::Verify);
    }
    load(&path)
}

fn saved_manifest(snapshot: &Path, receipt: &Receipt) -> Result<Manifest> {
    let path = snapshot.join("manifest.json");
    if !exists(&path)? || tree::hash(&path)? != receipt.manifest {
        return Err(Error::Verify);
    }
    load(&path)
}

/// The legacy files of the snapshot, checked before the current tree moves.
pub(super) fn original(root: &Path, receipt: &Receipt) -> Result<(PathBuf, Manifest)> {
    let snapshot = adjacent(root, "0.1.x", &receipt.id)?;
    validate(&snapshot)?;
    saved_startup(&snapshot, receipt)?;
    let files = saved_manifest(&snapshot, receipt)?;
    let original = snapshot.join("data");
    tree::verify(&original, &files)?;
    Ok((original, files))
}

/// Configuration edited since the upgrade, which stays in the moved tree.
fn changed(
    moved: &Path,
    receipt: &Receipt,
    current: &Manifest,
    files: &Manifest,
) -> Result<Vec<&'static str>> {
    let mut kept = Vec::new();
    let providers = moved.join("v2/providers.json");
    if !exists(&providers)? || tree::hash(&providers)? != receipt.provider_hash {
        kept.push("v2/providers.json");
    }
    for name in policy::FILES {
        let path = moved.join(name);
        let hash = exists(&path)?.then(|| tree::hash(&path)).transpose()?;
        if hash.as_ref() != receipt.policy.get(name) {
            kept.push(name);
        }
    }
    for name in [
        "oidc-rules.json",
        "providers.json",
        "settings.json",
        "caller-keys.json",
        "v2/settings.json",
    ] {
        if current.get(Path::new(name)) != files.get(Path::new(name)) {
            kept.push(name);
        }
    }
    Ok(kept)
}

struct Outcome {
    added: u64,
    updated: usize,
    kept: Vec<&'static str>,
    lost: usize,
    exported: bool,
}
impl Outcome {
    fn report(&self, id: &str) -> String {
        let kept = if self.kept.is_empty() {
            "none".into()
        } else {
            self.kept.join(", ")
        };
        let exported = if self.exported {
            ""
        } else {
            " The usage database could not be read, so calls it had not yet written to usage.jsonl stay there."
        };
        let lost = match self.lost {
            0 => String::new(),
            lost => format!(
                " Links to make again by hand: {lost}, listed in the snapshot's manifest.json."
            ),
        };
        format!(
            "Rollback complete. Preserved current data beside the original in moepie-0.2.x-{id}. Changed configuration left there: {kept}. Public settings return to their snapshot because only usage and newer credentials carry forward. Review sharing before restarting: keys revoked only in 0.2 may work again. Newer credential files: {}. Usage bytes carried back: {}.{exported}{lost} Permanent private snapshot retained.\n",
            self.updated, self.added
        )
    }
}

impl Migration<'_> {
    pub(super) fn revert(&self, root: &Path) -> Result<String> {
        let p = self.progress;
        tree::walk(root)?;
        let receipt: Receipt = load(&root.join("v2/migration.json"))?;
        let (original, files) = original(root, &receipt)?;
        let mut tx = self.begin(root, true)?;
        let moved = adjacent(root, "0.2.x", &tx.id)?;
        let work = adjacent(root, "work", &tx.id)?;
        if exists(&moved)? || exists(&work)? {
            return Err(Error::Conflict);
        }
        self.stop(root, &tx)?;
        // No writer may start until the last calls are in the log.
        let gate = self.enter(root)?;
        p.stage(Stage::Rollback);
        let current = tree::walk(root)?;
        let needed = tree::size(&files)
            .saturating_add(tree::usage(&current))
            .saturating_add(16 << 20);
        if self.host.available(root)? < needed {
            return Err(Error::Space);
        }
        let exported = finish_export(&root.join("v2"));
        tree::work_directory(&work, root, p)?;
        // Windows cannot rename a folder with an open file in it.
        drop(gate);
        tree::rename(root, &moved, p)?;
        let restored = work.join("restored");
        // The live root, now at `moved`, owns the current named permissions.
        tree::copy_tree(&original, &restored, &files, &moved, p)?;
        let runtime = restored.join(".moepie-runtime");
        if !exists(&runtime)? {
            tree::directory(&runtime, p)?;
        }
        // Fresh ones: the user may have deleted `pending` from the current tree.
        for (name, text) in GUARDS {
            tree::put(&restored.join(name), text, p)?;
        }
        let outcome = Outcome {
            added: carry_log(&moved, &restored, p)?,
            updated: self.carry_credentials(&original, &moved, &restored)?,
            kept: changed(&moved, &receipt, &current, &files)?,
            lost: tree::lost_links(&moved, &files),
            exported,
        };
        let report = outcome.report(&tx.id);
        // An attempt that was interrupted may have left one already.
        tree::atomic(&moved.join("v2/rollback.txt"), report.as_bytes(), p)?;
        // Only this lets a recovery take a folder at the original path for ours.
        tx.publishing = true;
        tree::atomic(&locate::journal(root)?, &json(&tx)?, p)?;
        tree::rename(&restored, root, p)?;
        self.resume_rollback(root, &tx)?;
        remove(&locate::journal(root)?, p)?;
        Ok(report)
    }

    /// Bring back sign-ins renewed since the upgrade. Old ones no longer work.
    fn carry_credentials(&self, original: &Path, moved: &Path, restored: &Path) -> Result<usize> {
        let Some(codec) = self.credentials else {
            return Ok(0);
        };
        let mut updated = 0;
        for cred in codec.changes(original, moved)? {
            if cred.current_revision <= cred.previous_revision {
                continue;
            }
            let rel = &cred.relative;
            if rel.components().count() != 1
                || !matches!(rel.components().next(), Some(Component::Normal(_)))
                || !rel.to_str().is_some_and(|name| CREDENTIALS.contains(&name))
            {
                return Err(Error::Conflict);
            }
            // The writer follows a link, and this file is the user's then.
            let target = restored.join(rel);
            self.progress.checkpoint("rollback.credentials")?;
            let mode = prepare_copy(&target)?;
            fs_store::write_atomic(&target, &cred.bytes, Access::Private)?;
            if mode.is_some_and(|mode| mode.readonly()) {
                let mut private = fs::metadata(&target)?.permissions();
                private.set_readonly(true);
                fs::set_permissions(&target, private)?;
            }
            updated += 1;
        }
        Ok(updated)
    }

    pub(super) fn resume_rollback(&self, root: &Path, tx: &Transaction) -> Result<()> {
        let moved = adjacent(root, "0.2.x", &tx.id)?;
        let work = adjacent(root, "work", &tx.id)?;
        validate(&moved)?;
        validate(&work)?;
        let p = self.progress;
        let published =
            tx.publishing && exists(root)? && exists(&moved)? && !exists(&work.join("restored"))?;
        if published {
            // Without the last guard only cleaning up is left, and 0.1.x may
            // already be writing here again.
            if exists(&root.join(MARK))? {
                validate(&root.join(".moepie-runtime"))?;
                validate(&moved.join("v2"))?;
                let receipt: Receipt = load(&moved.join("v2/migration.json"))?;
                let snapshot = adjacent(root, "0.1.x", &receipt.id)?;
                validate(&snapshot)?;
                let saved = saved_startup(&snapshot, &receipt)?;
                let files = saved_manifest(&snapshot, &receipt)?;
                tree::relink(&moved, root, &files, p)?;
                p.checkpoint("startup.restore")?;
                self.host.restore(root, Version::Legacy, &saved)?;
                remove(&root.join(PENDING), p)?;
                remove(&root.join(MARK), p)?;
            }
            p.checkpoint("startup.discard")?;
            self.host.discard(root, Version::Current, &tx.startup)?;
        } else {
            if exists(&moved)? {
                // Something made a new folder while the path was free. Leave
                // both alone for the user to sort out.
                if exists(root)? {
                    return Err(Error::Recovery);
                }
                p.checkpoint("restore.before")?;
                fs::rename(&moved, root)?;
                tree::sync_parent(root)?;
                p.checkpoint("restore.after")?;
            }
            p.checkpoint("startup.restore")?;
            self.host.restore(root, Version::Current, &tx.startup)?;
        }
        cleanup(&work, p)
    }
}

/// The last calls may be committed but not yet in the log, and the log is what
/// goes back. Opening the ledger completes it. Damage there must not keep the
/// user from returning to 0.1.x.
fn finish_export(v2: &Path) -> bool {
    exists(&v2.join("usage.sqlite3")).unwrap_or(false)
        && SqliteLedger::open(v2).is_ok_and(|ledger| ledger.close().is_ok())
}

fn continues(log: &Path, start: &Path) -> Result<bool> {
    let length = fs::metadata(start)?.len();
    if fs::metadata(log)?.len() < length {
        return Ok(false);
    }
    let mut digest = Sha256::new();
    std::io::copy(&mut fs::File::open(log)?.take(length), &mut digest)?;
    Ok(format!("{:x}", digest.finalize()) == tree::hash(start)?)
}

/// Both names are normally one file. A tool that replaced either leaves two,
/// and new calls reach only one of them. Take the one that has them all.
fn newest_log(moved: &Path) -> Result<Option<PathBuf>> {
    let (public, ledger) = (moved.join(LOG), moved.join("v2").join(LOG));
    match (exists(&public)?, exists(&ledger)?) {
        (false, false) => Ok(None),
        (true, false) => Ok(Some(public)),
        (false, true) => Ok(Some(ledger)),
        (true, true) if continues(&ledger, &public)? => Ok(Some(ledger)),
        (true, true) if continues(&public, &ledger)? => Ok(Some(public)),
        (true, true) => Err(Error::Conflict),
    }
}

/// Only the verified staging copy may be made writable. The original and
/// snapshot can be read-only, including the target of a Windows replacement.
fn prepare_copy(path: &Path) -> Result<Option<fs::Permissions>> {
    if !exists(path)? {
        return Ok(None);
    }
    let mode = fs::metadata(path)?.permissions();
    if mode.readonly() {
        #[cfg(unix)]
        let writable = std::os::unix::fs::PermissionsExt::from_mode(0o600);
        #[cfg(windows)]
        let writable = {
            let mut private = mode.clone();
            #[expect(
                clippy::permissions_set_readonly_false,
                reason = "Windows only clears FILE_ATTRIBUTE_READONLY. Unix sets 0600 above."
            )]
            private.set_readonly(false);
            private
        };
        fs::set_permissions(path, writable)?;
    }
    Ok(Some(mode))
}

fn carry_log(moved: &Path, restored: &Path, p: &dyn Progress) -> Result<u64> {
    let log = restored.join(LOG);
    let Some(latest) = newest_log(moved)? else {
        return Ok(0);
    };
    let mut old = 0;
    if exists(&log)? {
        if !continues(&latest, &log)? {
            return Err(Error::Conflict);
        }
        old = fs::metadata(&log)?.len();
    }
    let mut reader = fs::File::open(&latest)?;
    let now = reader.metadata()?.len();
    reader.seek(SeekFrom::Start(old))?;
    // The ledger ends an open last line before it adds to the log. That alone
    // is not a call.
    let mut start = Vec::new();
    reader.by_ref().take(2).read_to_end(&mut start)?;
    if start.is_empty() || start == b"\n" {
        return Ok(0);
    }
    reader.seek(SeekFrom::Start(old))?;
    p.checkpoint("rollback.usage")?;
    let original_mode = prepare_copy(&log)?;
    let mut out = AppendFile::open(&log)?;
    let mut buf = vec![0; 128 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.append(&buf[..n])?;
    }
    out.sync()?;
    drop(out);
    if let Some(mode) = original_mode {
        fs::set_permissions(&log, mode)?;
    }
    tree::sync_parent(&log)?;
    if tree::hash(&log)? != tree::hash(&latest)? {
        return Err(Error::Verify);
    }
    Ok(now - old)
}

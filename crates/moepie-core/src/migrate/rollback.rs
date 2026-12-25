use super::{
    engine::{MARK, PENDING, Receipt, Transaction, adjacent, cleanup, load, remove},
    locate::{exists, validate},
    tree::{self, Manifest},
    *,
};
use crate::fs_store::{self, Access, AppendFile};
use sha2::{Digest, Sha256};
use std::{fs, io::Read, path::Component};

fn saved_startup(snapshot: &Path, receipt: &Receipt) -> Result<Vec<u8>> {
    let path = snapshot.join("startup.json");
    if !exists(&path)? || tree::hash(&path)? != receipt.startup_hash {
        return Err(Error::Verify);
    }
    load(&path)
}

impl Migration<'_> {
    pub(super) fn revert(&self, root: &Path) -> Result<String> {
        let p = self.progress;
        tree::walk(root)?;
        let receipt: Receipt = load(&root.join("v2/migration.json"))?;
        let snapshot = adjacent(root, "0.1.x", &receipt.id)?;
        validate(&snapshot)?;
        let original = snapshot.join("data");
        let manifest = snapshot.join("manifest.json");
        if !exists(&manifest)? || tree::hash(&manifest)? != receipt.manifest {
            return Err(Error::Verify);
        }
        // A damaged startup record must fail before the current tree moves.
        saved_startup(&snapshot, &receipt)?;
        let files: Manifest = load(&manifest)?;
        if tree::walk(&original)? != files || !exists(&root.join(PENDING))? {
            return Err(Error::Verify);
        }
        let tx = self.begin(root, true)?;
        let moved = adjacent(root, "0.2.x", &tx.id)?;
        let work = adjacent(root, "work", &tx.id)?;
        if exists(&moved)? || exists(&work)? {
            return Err(Error::Conflict);
        }
        self.stop(root, &tx)?;
        p.stage(Stage::Rollback);
        let current = tree::walk(root)?;
        let needed = tree::size(&files).saturating_add(tree::size(&current));
        if self.host.available(root)? < needed {
            return Err(Error::Space);
        }
        tree::directory(&work, p)?;
        tree::rename(root, &moved, p)?;
        let restored = work.join("restored");
        tree::copy_tree(&original, &restored, &files, p)?;
        let runtime = restored.join(".moepie-runtime");
        if !exists(&runtime)? {
            tree::directory(&runtime, p)?;
        }
        for marker in [PENDING, MARK] {
            tree::stream(&moved.join(marker), &restored.join(marker), p)?;
        }
        let added = carry_log(&moved, &restored, p)?;
        let mut updated = 0;
        if let Some(codec) = self.credentials {
            for cred in codec.changes(&original, &moved)? {
                if cred.current_revision <= cred.previous_revision {
                    continue;
                }
                let rel = &cred.relative;
                if rel.components().count() != 1
                    || !matches!(rel.components().next(), Some(Component::Normal(_)))
                    || !matches!(
                        rel.to_str(),
                        Some("logins.json" | "plugin-auth.json" | "mcp-signins.json")
                    )
                {
                    return Err(Error::Conflict);
                }
                p.checkpoint("rollback.credentials")?;
                fs_store::write_atomic(&restored.join(rel), &cred.bytes, Access::Private)?;
                updated += 1;
            }
        }
        let mut kept = Vec::new();
        if !exists(&moved.join("v2/providers.json"))?
            || tree::hash(&moved.join("v2/providers.json"))? != receipt.provider_hash
        {
            kept.push("v2/providers.json");
        }
        for name in [
            "providers.json",
            "settings.json",
            "caller-keys.json",
            "v2/settings.json",
        ] {
            if current.get(Path::new(name)) != files.get(Path::new(name)) {
                kept.push(name);
            }
        }
        let report = format!(
            "Rollback complete. Preserved current data beside the original in moepie-0.2.x-{}. Changed configuration left there: {}. Newer credential files: {}. Usage bytes carried back: {}. Permanent private snapshot retained.\n",
            tx.id,
            if kept.is_empty() {
                "none".into()
            } else {
                kept.join(", ")
            },
            updated,
            added
        );
        tree::put(&moved.join("v2/rollback.txt"), report.as_bytes(), p)?;
        tree::rename(&restored, root, p)?;
        self.resume_rollback(root, &tx)?;
        remove(&locate::journal(root)?)?;
        Ok(report)
    }

    pub(super) fn resume_rollback(&self, root: &Path, tx: &Transaction) -> Result<()> {
        let moved = adjacent(root, "0.2.x", &tx.id)?;
        let work = adjacent(root, "work", &tx.id)?;
        validate(&moved)?;
        validate(&work)?;
        if exists(&moved)? && exists(root)? {
            if exists(&work.join("restored"))? || exists(&root.join("v2"))? {
                return Err(Error::Recovery);
            }
            validate(&root.join(".moepie-runtime"))?;
            // The complete restored tree was published with both guards.
            validate(&moved.join("v2"))?;
            let receipt: Receipt = load(&moved.join("v2/migration.json"))?;
            let snapshot = adjacent(root, "0.1.x", &receipt.id)?;
            validate(&snapshot)?;
            let saved = saved_startup(&snapshot, &receipt)?;
            self.host.restore(root, Version::Legacy, &saved)?;
            remove(&root.join(PENDING))?;
            if !receipt.runtime && exists(&root.join(".moepie-runtime"))? {
                fs::remove_dir(root.join(".moepie-runtime"))?;
            }
            remove(&root.join(MARK))?;
        } else {
            if !exists(root)? {
                fs::rename(&moved, root)?;
                tree::sync_parent(root)?;
            }
            self.host.restore(root, Version::Current, &tx.startup)?;
        }
        cleanup(&work)
    }
}

fn carry_log(moved: &Path, restored: &Path, p: &dyn Progress) -> Result<u64> {
    let log = restored.join("usage.jsonl");
    let latest = moved.join("usage.jsonl");
    let old = if exists(&log)? {
        fs::metadata(&log)?.len()
    } else {
        0
    };
    let mut reader = fs::File::open(latest)?;
    let now = reader.metadata()?.len();
    if now < old {
        return Err(Error::Conflict);
    }
    if old > 0 {
        let mut digest = Sha256::new();
        std::io::copy(&mut reader.by_ref().take(old), &mut digest)?;
        if format!("{:x}", digest.finalize()) != tree::hash(&log)? {
            return Err(Error::Conflict);
        }
    }
    if now == old {
        return Ok(0);
    }
    p.checkpoint("rollback.usage")?;
    let original_mode = exists(&log)?
        .then(|| fs::metadata(&log).map(|m| m.permissions()))
        .transpose()?;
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
    if tree::hash(&log)? != tree::hash(&moved.join("usage.jsonl"))? {
        return Err(Error::Verify);
    }
    Ok(now - old)
}

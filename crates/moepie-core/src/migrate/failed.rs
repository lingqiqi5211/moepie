//! Only an undone import can register a failed snapshot. Never discover
//! candidates by globbing siblings or by sorting user-controlled timestamps.
use super::{
    Error, Progress, Result,
    engine::{Receipt, adjacent, cleanup, json, load, remove},
    locate::{exists, sibling, validate},
    tree,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

const RECORD: &str = "failed.json";
const MANIFEST: &str = "manifest.json";
const STARTUP: &str = "startup.json";
const INCOMPLETE: &str = "Failed snapshot cleanup incomplete. Check private backups.";

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Proof {
    id: String,
    manifest: String,
    startup: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Failures {
    root: PathBuf,
    entries: Vec<Proof>,
    retiring: BTreeSet<String>,
    report: String,
}

impl Proof {
    pub(super) fn new(receipt: &Receipt) -> Self {
        Self {
            id: receipt.id.clone(),
            manifest: receipt.manifest.clone(),
            startup: receipt.startup_hash.clone(),
        }
    }

    fn path(&self, root: &Path, version: &str) -> Result<PathBuf> {
        let path = adjacent(root, version, &self.id)?;
        // YYYYMMDD-HHMMSS- followed by exactly sixteen lower-case hex digits.
        if !self.id.bytes().enumerate().all(|(i, b)| match i {
            8 | 15 => b == b'-',
            0..=14 => b.is_ascii_digit(),
            _ => b.is_ascii_hexdigit() && !b.is_ascii_uppercase(),
        }) || path.as_os_str().eq_ignore_ascii_case(root.as_os_str())
        {
            return Err(Error::Conflict);
        }
        validate(&path)?;
        Ok(path)
    }

    fn check(&self, path: &Path, partial: bool) -> Result<()> {
        validate(path)?;
        for entry in fs::read_dir(path)? {
            if !matches!(
                entry?.file_name().to_str(),
                Some("data" | MANIFEST | STARTUP | RECORD)
            ) {
                return Err(Error::Conflict);
            }
        }
        let data = path.join("data");
        let startup = path.join(STARTUP);
        let manifest = path.join(MANIFEST);
        if !exists(&manifest)?
            || tree::hash(&manifest)? != self.manifest
            || !exists(&startup)?
            || tree::hash(&startup)? != self.startup
        {
            return Err(Error::Verify);
        }
        tree::check_removal(&data, &load(&manifest)?, partial)
    }

    fn register(&self, root: &Path, p: &dyn Progress) -> Result<()> {
        let path = self.path(root, "0.1.x")?;
        self.check(&path, false)?;
        let record = path.join(RECORD);
        if !exists(&record)? {
            tree::atomic(&record, &json(self)?, p)?;
        }
        self.matches(&record)
    }

    fn matches(&self, record: &Path) -> Result<()> {
        if &load::<Self>(record)? != self {
            return Err(Error::Verify);
        }
        Ok(())
    }

    fn gone(&self, root: &Path) -> Result<bool> {
        Ok(!exists(&self.path(root, "0.1.x")?)? && !exists(&self.path(root, "pruning")?)?)
    }

    fn ready(&self, root: &Path) -> Result<()> {
        let old = self.path(root, "0.1.x")?;
        self.matches(&old.join(RECORD))?;
        self.check(&old, false)?;
        if exists(&self.path(root, "pruning")?)? {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    fn prune(&self, root: &Path, p: &dyn Progress) -> Result<()> {
        let old = self.path(root, "0.1.x")?;
        let retired = self.path(root, "pruning")?;
        if exists(&old)? {
            p.checkpoint("snapshot.retire")?;
            self.ready(root)?;
            tree::rename(&old, &retired, p)?;
        }
        if !exists(&retired)? {
            return Ok(());
        }
        // Keep both proofs through recursive removal. On resumption check
        // every survivor against the same manifest, including unknown files.
        let data = retired.join("data");
        let record = retired.join(RECORD);
        if exists(&data)? {
            self.matches(&record)?;
            self.check(&retired, true)?;
            cleanup(&data, p)?;
        }
        p.checkpoint("snapshot.metadata")?;
        self.finish(&retired, p)
    }

    fn finish(&self, retired: &Path, p: &dyn Progress) -> Result<()> {
        // Interrupted between unlinks: remove only the exact metadata that
        // still matches. An empty directory needs no recursive removal.
        let record = retired.join(RECORD);
        if exists(&record)? {
            self.matches(&record)?;
            for (file, digest) in [(STARTUP, &self.startup), (MANIFEST, &self.manifest)] {
                let path = retired.join(file);
                if exists(&path)? {
                    if &tree::hash(&path)? != digest {
                        return Err(Error::Verify);
                    }
                    remove(&path, p)?;
                }
            }
            remove(&record, p)?;
        }
        fs::remove_dir(retired)?;
        tree::sync_parent(retired)
    }
}

fn collect(root: &Path, id: &str, proof: Proof, p: &dyn Progress) -> Result<()> {
    let path = sibling(root, ".moepie-failures.json")?;
    let mut failures: Failures = if exists(&path)? {
        load(&path)?
    } else {
        Failures {
            root: root.to_owned(),
            entries: vec![],
            retiring: BTreeSet::new(),
            report: String::new(),
        }
    };
    let same_root = failures.root == root
        || cfg!(windows)
            && failures
                .root
                .as_os_str()
                .eq_ignore_ascii_case(root.as_os_str());
    if !same_root || id != proof.id {
        return Err(Error::Conflict);
    }
    failures.report = INCOMPLETE.into();
    if let Err(error) = proof.register(root, p) {
        tree::atomic(&path, &json(&failures)?, p)?;
        return Err(error);
    }
    // Forget missing backups without granting permission to prune anything.
    // Inaccessible or redirected paths keep their proof for a later retry.
    failures
        .entries
        .retain(|entry| entry.id != id && !entry.gone(root).unwrap_or(false));
    failures.retiring.remove(id);
    for entry in &failures.entries {
        if entry.ready(root).is_ok() {
            failures.retiring.insert(entry.id.clone());
        }
    }
    failures.entries.push(proof);
    // Persist both the latest proof and the exact set authorized to use
    // the partial-deletion path. A lookalike renamed folder cannot opt in.
    tree::atomic(&path, &json(&failures)?, p)?;
    failures
        .entries
        .retain(|entry| !failures.retiring.contains(&entry.id) || entry.prune(root, p).is_err());
    failures
        .retiring
        .retain(|id| failures.entries.iter().any(|entry| &entry.id == id));
    if failures.entries.len() != 1 {
        tree::atomic(&path, &json(&failures)?, p)?;
        return Err(Error::Storage);
    }
    failures.report = "Latest failed snapshot retained.".into();
    tree::atomic(&path, &json(&failures)?, p)
}

pub(super) fn retain(root: &Path, id: &str, proof: Proof, p: &dyn Progress) {
    if collect(root, id, proof, p).is_err() {
        // Even the report may be unwritable on a full volume. Surface the
        // warning without replacing the original migration error.
        let _ = p.checkpoint("snapshot.cleanup.warning");
    }
}

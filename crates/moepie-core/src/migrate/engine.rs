use super::{
    ledger::{self, Counts},
    locate::{exists, journal, sibling, validate},
    provider::{self, Converted},
    tree::{self, Manifest},
    *,
};
use crate::{
    fs_store::FileLock,
    providers::{ProviderFile, ProviderStore},
};
use serde::{Deserialize, Serialize};
use std::{fs, time::Instant};

pub(super) const PENDING: &str = ".moepie-runtime/pending";
pub(super) const MARK: &str = "moepie-upgraded.json";
/// Both are shown by 0.1.x, `pending` as it is.
pub(super) const GUARDS: [(&str, &[u8]); 2] = [
    (
        PENDING,
        b"Upgraded to Moepie 0.2. Run moepie rollback to return to 0.1.x.\n",
    ),
    (
        MARK,
        b"{\"version\":\"0.2.0\",\"rollback\":\"moepie rollback\"}\n",
    ),
];
/// Whole files that a rollback can bring back with a newer sign-in.
pub(super) const CREDENTIALS: [&str; 3] = ["logins.json", "plugin-auth.json", "mcp-signins.json"];
pub(super) const RUNTIME: &str = ".moepie-runtime";
const GATE: &str = ".moepie-runtime/gate";
pub(super) const RECEIPT: &str = "v2/migration.json";
const LOG: &str = "usage.jsonl";
const LIMIT: Duration = Duration::from_secs(30);

#[derive(Serialize, Deserialize)]
pub(super) struct Receipt {
    pub id: String,
    pub manifest: String,
    pub startup_hash: String,
    pub provider_hash: String,
    pub policy: std::collections::BTreeMap<String, String>,
    pub log: bool,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Transaction {
    pub id: String,
    pub rollback: bool,
    pub startup: Vec<u8>,
    pub log: bool,
    pub publishing: bool,
    #[serde(default)]
    snapshot: Option<failed::Proof>,
    #[serde(default)]
    retired: retired::Publication,
    #[serde(default)]
    retired_only: bool,
    #[serde(default)]
    retired_committed: bool,
}

pub(super) fn json(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|_| Error::Storage)
}
pub(super) fn load<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    if !exists(path)? {
        return Err(Error::Recovery);
    }
    serde_json::from_slice(&fs::read(path)?).map_err(|_| Error::Recovery)
}

fn unique() -> Result<String> {
    let mut salt = [0u8; 8];
    getrandom::fill(&mut salt).map_err(|_| Error::Storage)?;
    Ok(format!(
        "{}-{:016x}",
        jiff::Timestamp::now().strftime("%Y%m%d-%H%M%S"),
        u64::from_le_bytes(salt)
    ))
}

pub(super) fn adjacent(root: &Path, version: &str, id: &str) -> Result<PathBuf> {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return Err(Error::Recovery);
    }
    Ok(root.with_file_name(format!("moepie-{version}-{id}")))
}

pub(super) fn remove(path: &Path, p: &dyn Progress) -> Result<()> {
    if exists(path)? {
        p.checkpoint("remove.before")?;
        fs::remove_file(path)?;
        tree::sync_parent(path)?;
        p.checkpoint("remove.after")?;
    }
    Ok(())
}

/// A copied folder can be read-only, and Unix then keeps everything in it. The
/// original stays as it is: this only enters our own copy and follows no link.
#[cfg(unix)]
fn make_removable(work: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut todo = vec![work.to_owned()];
    while let Some(dir) = todo.pop() {
        let mode = fs::symlink_metadata(&dir)?.permissions().mode();
        if mode & 0o700 != 0o700 {
            fs::set_permissions(&dir, fs::Permissions::from_mode(mode | 0o700))?;
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                todo.push(entry.path());
            }
        }
    }
    Ok(())
}

/// Remove a folder that this transaction made.
pub(super) fn cleanup(path: &Path, p: &dyn Progress) -> Result<()> {
    if exists(path)? {
        validate(path)?;
        p.checkpoint("cleanup.before")?;
        #[cfg(unix)]
        make_removable(path)?;
        fs::remove_dir_all(path)?;
        tree::sync_parent(path)?;
        p.checkpoint("cleanup.after")?;
    }
    Ok(())
}

pub(super) const COOPERATING: &str = "run-auth-";

/// Migration excludes every running version. The credential writer only
/// excludes programs that still write with a disposable timestamp marker.
pub(super) fn idle(root: &Path) -> Result<()> {
    check_leases(root, |_| true)
}

pub(crate) fn legacy_idle(root: &Path) -> Result<()> {
    check_leases(root, |name| {
        !name
            .strip_prefix(COOPERATING)
            .is_some_and(|token| token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit()))
    })
}

fn check_leases(root: &Path, include: impl Fn(&str) -> bool) -> Result<()> {
    let runtime = root.join(RUNTIME);
    if !exists(&runtime)? {
        return Ok(());
    }
    for item in fs::read_dir(runtime)? {
        let item = item?;
        let name = item.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("run-") && include(&name) {
            let path = item.path();
            exists(&path)?;
            let lease = match fs::File::open(path) {
                Ok(lease) => lease,
                // Its process has just ended and taken it along.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            lease.try_lock().map_err(|_| Error::Busy)?;
        }
    }
    Ok(())
}

/// The snapshot and the new files are published by rename from beside the
/// folder, so a volume mounted at the folder itself cannot be upgraded.
fn one_volume(root: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let parent = root.parent().ok_or(Error::Environment)?;
        if fs::metadata(root)?.dev() != fs::metadata(parent)?.dev() {
            return Err(Error::Volume);
        }
    }
    #[cfg(not(unix))]
    let _ = root; // Windows mounts a volume through a link, already refused.
    Ok(())
}

pub(super) fn lock(root: &Path) -> Result<FileLock> {
    let path = sibling(root, ".moepie-upgrade.lock")?;
    exists(&path)?;
    FileLock::take(&path, Duration::ZERO)
        .ok()
        .filter(FileLock::cross_process)
        .ok_or(Error::Busy)
}

struct InstallPaths<'a> {
    source: &'a Path,
    work: &'a Path,
}

struct Preview {
    files: Manifest,
    config: Converted,
    counts: Counts,
    retired: retired::Plan,
}
impl Preview {
    fn report(&self) -> String {
        let c = &self.config;
        let u = &self.counts;
        format!(
            "Providers: {}. Keys: {}. Isolated: {}.\nUsage: {} records, {} bad lines skipped. Input {}, output {}, cache read {}, cache write {}, recorded cost {} USD ({} priced).\nPreserved: public settings, legacy originals, agent state, profiles and library, discovery, quotas and other files. Retired sign-ins are reported below. Rebuildable caches excluded.\n{}",
            c.providers,
            c.keys,
            c.disabled.len(),
            u.calls,
            u.bad,
            u.input,
            u.output,
            u.read,
            u.write,
            u.cost,
            u.priced,
            c.notes.join("\n")
        )
    }
}

impl Migration<'_> {
    fn preview(&self, root: &Path) -> Result<Preview> {
        self.progress.stage(Stage::Preview);
        self.plan(root)
    }
    fn plan(&self, root: &Path) -> Result<Preview> {
        one_volume(root)?;
        let files = tree::walk(root)?;
        if exists(&root.join("v2"))? || exists(&root.join(PENDING))? || exists(&root.join(MARK))? {
            return Err(Error::Conflict);
        }
        // Rollback may replace these, which must not reach through a link.
        for name in CREDENTIALS {
            exists(&root.join(name))?;
        }
        let mut config = provider::convert(root)?;
        let retired = retired::Plan::read(root, root)?;
        for note in &retired.notes {
            if !config.notes.contains(note) {
                config.notes.push(note.clone());
            }
        }
        let counts = ledger::scan(root, None, &config, self.progress)?;
        // One full copy, then the log once more and as an indexed database.
        let mut required = tree::size(&files)
            .saturating_add(tree::usage(&files).saturating_mul(4))
            .saturating_add(counts.calls.saturating_mul(2048))
            .saturating_add(retired.staging_space(root)?)
            .saturating_add(16 << 20);
        for step in self.steps {
            required = required.saturating_add(step.preview(root, &mut config.notes)?);
        }
        if self.host.available(root)? < required {
            return Err(Error::Space);
        }
        Ok(Preview {
            files,
            config,
            counts,
            retired,
        })
    }
    pub(super) fn begin(&self, root: &Path, rollback: bool) -> Result<Transaction> {
        let version = if rollback {
            Version::Current
        } else {
            Version::Legacy
        };
        // Refuse redirected paths before disabling startup.
        validate(&root.join(RUNTIME))?;
        exists(&root.join(GATE))?;
        let startup = self.host.startup(root, version)?;
        Ok(Transaction {
            id: unique()?,
            rollback,
            startup,
            log: exists(&root.join(LOG))?,
            publishing: false,
            snapshot: None,
            retired: Default::default(),
            retired_only: false,
            retired_committed: false,
        })
    }
    pub(super) fn stop(&self, root: &Path, tx: &Transaction) -> Result<()> {
        let p = self.progress;
        p.stage(Stage::Stop);
        tree::atomic(&journal(root)?, &json(tx)?, p)?;
        let start = Instant::now();
        p.checkpoint("startup.disable")?;
        self.host.stop(
            root,
            if tx.rollback || tx.retired_only {
                Version::Current
            } else {
                Version::Legacy
            },
            &tx.startup,
            LIMIT,
        )?;
        p.checkpoint("startup.disabled")?;
        if start.elapsed() > LIMIT {
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn upgrade(&self, root: &Path, mut tx: Transaction) -> Result<String> {
        let p = self.progress;
        self.stop(root, &tx)?;
        // Exclude only our additions from the snapshot. Never unlink a live
        // gate on undo or rollback: another process may already hold its lock.
        let had_runtime = exists(&root.join(RUNTIME))?;
        let had_gate = exists(&root.join(GATE))?;
        let _gate = self.enter(root)?;
        // The live application could have appended calls during the preview.
        let mut plan = self.plan(root)?;
        if !had_gate {
            plan.files.remove(Path::new(GATE));
        }
        if !had_runtime {
            plan.files.remove(Path::new(RUNTIME));
        }
        tx.log = exists(&root.join(LOG))?;
        p.stage(Stage::Snapshot);
        let snapshot = adjacent(root, "0.1.x", &tx.id)?;
        let work = adjacent(root, "work", &tx.id)?;
        tree::work_directory(&work, root, p)?;
        // Some removable drives have no hard links. Find out before copying.
        let probe = work.join("probe");
        tree::put(&probe, b"probe\n", p)?;
        fs::hard_link(&probe, work.join("linked")).map_err(|_| Error::Volume)?;
        let receipt = self.freeze(root, &work.join("snapshot"), &plan, &tx)?;
        // Persist the hashes before rename. A crash immediately afterwards
        // already leaves a complete snapshot, even before v2 publication.
        if exists(&snapshot)? {
            return Err(Error::Conflict);
        }
        tx.snapshot = Some(failed::Proof::new(&receipt));
        tree::atomic(&journal(root)?, &json(&tx)?, p)?;
        tree::rename(&work.join("snapshot"), &snapshot, p)?;
        p.stage(Stage::Install);
        tx.publishing = true;
        tree::atomic(&journal(root)?, &json(&tx)?, p)?;
        let report = format!(
            "Legacy import complete.\n{}\nPermanent private snapshot beside the data directory: moepie-0.1.x-{} ({} bytes of data). Contains credentials. Keep it private.\n",
            plan.report(),
            tx.id,
            tree::size(&plan.files)
        );
        self.install(
            InstallPaths {
                source: &snapshot.join("data"),
                work: &work,
            },
            &plan,
            receipt,
            &report,
        )?;
        tree::rename(&work.join("v2"), &root.join("v2"), p)?;
        p.stage(Stage::Verify);
        self.confirm(&root.join("v2"), &plan)?;
        self.link_log(root, tx.log)?;
        tree::verify(&snapshot.join("data"), &plan.files)?;
        // An old command without a lease could still have written meanwhile.
        if !tree::untouched(root, &plan.files)? {
            return Err(Error::Busy);
        }
        let frozen = retired::Plan::read(&snapshot.join("data"), root)?;
        if frozen != plan.retired {
            return Err(Error::Verify);
        }
        tx.retired = frozen.stage(&snapshot.join("data"), &work, p)?;
        if !tx.retired.empty() {
            tree::atomic(&journal(root)?, &json(&tx)?, p)?;
            tx.retired.apply(root, &work, p)?;
            if !tree::untouched_with(root, &plan.files, &tx.retired.hashes())? {
                return Err(Error::Busy);
            }
        }
        p.stage(Stage::Mark);
        self.mark(root, &work)?;
        p.checkpoint("work.cleanup")?;
        cleanup(&work, p)?;
        p.checkpoint("commit.before")?;
        remove(&journal(root)?, p)?;
        Ok(report)
    }

    /// Hold the gate datamove.Enter takes, so that no old version can start.
    pub(super) fn enter(&self, root: &Path) -> Result<FileLock> {
        let p = self.progress;
        let runtime = root.join(RUNTIME);
        if !exists(&runtime)? {
            tree::directory(&runtime, p)?;
        }
        validate(&runtime)?;
        let gate = root.join(GATE);
        exists(&gate)?;
        p.checkpoint("gate.lock")?;
        let gate = FileLock::take(&gate, Duration::ZERO)
            .ok()
            .filter(FileLock::cross_process)
            .ok_or(Error::Busy)?;
        idle(root)?;
        p.checkpoint("gate.locked")?;
        Ok(gate)
    }

    /// Write the whole snapshot and return what proves it unchanged later.
    fn freeze(
        &self,
        root: &Path,
        partial: &Path,
        plan: &Preview,
        tx: &Transaction,
    ) -> Result<Receipt> {
        let p = self.progress;
        tree::work_directory(partial, root, p)?;
        tree::snapshot(root, &partial.join("data"), &plan.files, p)?;
        let manifest = partial.join("manifest.json");
        tree::put(&manifest, &json(&plan.files)?, p)?;
        let startup = partial.join("startup.json");
        tree::put(&startup, &json(&tx.startup)?, p)?;
        Ok(Receipt {
            id: tx.id.clone(),
            manifest: tree::hash(&manifest)?,
            startup_hash: tree::hash(&startup)?,
            provider_hash: String::new(),
            policy: Default::default(),
            log: tx.log,
        })
    }

    /// Read the published folder back and compare it with the plan.
    fn confirm(&self, v2: &Path, plan: &Preview) -> Result<()> {
        let p = self.progress;
        p.checkpoint("verify.providers")?;
        let set = ProviderFile::open(&v2.join("providers.json"))
            .map_err(|_| Error::Verify)?
            .snapshot();
        if set.providers.len() != plan.config.providers
            || set.providers.iter().map(|x| x.keys.len()).sum::<usize>() != plan.config.keys
        {
            return Err(Error::Verify);
        }
        p.checkpoint("verify.ledger")?;
        ledger::verify(v2, &plan.counts)?;
        p.checkpoint("verify.extensions")?;
        for step in self.steps {
            step.verify(v2)?;
        }
        Ok(())
    }

    /// 6a opens a sibling export. Link the verified database's export to the
    /// original only after verification so import never rewrites it.
    fn link_log(&self, root: &Path, had_log: bool) -> Result<()> {
        let p = self.progress;
        let log = root.join("v2").join(LOG);
        if had_log {
            p.checkpoint("export.detach")?;
            remove(&log, p)?;
            p.checkpoint("export.link")?;
            fs::hard_link(root.join(LOG), &log)?;
        } else {
            p.checkpoint("export.create")?;
            fs::hard_link(&log, root.join(LOG))?;
        }
        p.checkpoint("export.linked")?;
        tree::sync_parent(&log)?;
        tree::sync_parent(&root.join(LOG))
    }

    /// Publish the two files that keep an old version from starting.
    fn mark(&self, root: &Path, work: &Path) -> Result<()> {
        let p = self.progress;
        for (name, _) in GUARDS {
            p.checkpoint(if name == PENDING {
                "pending.before"
            } else {
                "upgraded.before"
            })?;
            tree::rename(&work.join(name), &root.join(name), p)?;
            p.checkpoint(if name == PENDING {
                "pending.after"
            } else {
                "upgraded.after"
            })?;
        }
        Ok(())
    }

    fn install(
        &self,
        paths: InstallPaths<'_>,
        plan: &Preview,
        mut receipt: Receipt,
        report: &str,
    ) -> Result<()> {
        let p = self.progress;
        let InstallPaths { source, work } = paths;
        let v2 = work.join("v2");
        tree::directory(&v2, p)?;
        let config = &plan.config;
        let providers = v2.join("providers.json");
        tree::put(&providers, &config.bytes, p)?;
        receipt.provider_hash = tree::hash(&providers)?;
        tree::put(&v2.join("key-ids.json"), &json(&config.links)?, p)?;
        if !config.paused.is_empty() {
            tree::put(&v2.join("paused-keys.json"), &json(&config.paused)?, p)?;
        }
        tree::put(&v2.join("history.json"), &config.metadata, p)?;
        tree::put(&v2.join("attribution.json"), &json(&config.attribution)?, p)?;
        if !config.disabled.is_empty() {
            tree::directory(&v2.join("disabled"), p)?;
        }
        for (i, raw) in &config.disabled {
            tree::put(
                &v2.join(format!("disabled/{i}.json")),
                raw.get().as_bytes(),
                p,
            )?;
        }
        if ledger::scan(source, Some(&v2), config, p)? != plan.counts {
            return Err(Error::Verify);
        }
        if receipt.log {
            p.checkpoint("export.replace")?;
            remove(&v2.join(LOG), p)?;
            tree::stream(&source.join(LOG), &v2.join(LOG), p)?;
        }
        for step in self.steps {
            step.stage(source, &v2, p)?;
        }
        receipt.policy = policy::hashes(&v2)?;
        tree::put(&work.join(RECEIPT), &json(&receipt)?, p)?;
        tree::put(&v2.join("migration.txt"), report.as_bytes(), p)?;
        tree::directory(&work.join(RUNTIME), p)?;
        for (name, text) in GUARDS {
            tree::put(&work.join(name), text, p)?;
        }
        Ok(())
    }

    fn retry_retired(&self, root: &Path, check_only: bool) -> Result<String> {
        let plan = retired::Plan::read(root, root)?;
        if self.retired_space(root, &plan)? == 0 || check_only {
            return Ok(retired_report(&plan));
        }
        let _lock = lock(root)?;
        if exists(&journal(root)?)? || !exists(&root.join(MARK))? || !exists(&root.join(PENDING))? {
            return Err(Error::Busy);
        }
        let mut tx = self.begin(root, true)?;
        tx.rollback = false;
        tx.retired_only = true;
        let result = self.publish_retired(root, tx);
        self.finish(root, result)
    }

    fn retired_space(&self, root: &Path, plan: &retired::Plan) -> Result<u64> {
        let needed = plan.staging_space(root)?;
        if needed != 0 && self.host.available(root)? < needed.saturating_add(16 << 20) {
            return Err(Error::Space);
        }
        Ok(needed)
    }

    fn publish_retired(&self, root: &Path, mut tx: Transaction) -> Result<String> {
        let p = self.progress;
        self.stop(root, &tx)?;
        let _gate = self.enter(root)?;
        validate(&root.join("v2"))?;
        let plan = retired::Plan::read(root, root)?;
        self.retired_space(root, &plan)?;
        let work = adjacent(root, "work", &tx.id)?;
        p.stage(Stage::Install);
        tree::work_directory(&work, root, p)?;
        tx.retired = plan.stage(root, &work, p)?;
        tree::atomic(&journal(root)?, &json(&tx)?, p)?;
        tx.retired.apply(root, &work, p)?;
        tx.retired_committed = true;
        tree::atomic(&journal(root)?, &json(&tx)?, p)?;
        self.finish_retired(root, &work, &tx)?;
        remove(&journal(root)?, p)?;
        Ok(retired_report(&plan))
    }

    fn finish_retired(&self, root: &Path, work: &Path, tx: &Transaction) -> Result<()> {
        if !tx.retired_committed {
            retired::undo(
                &tx.retired,
                root,
                &work.join("retired-previous"),
                work,
                self.progress,
            )?;
        }
        cleanup(work, self.progress)?;
        self.host.restore(root, Version::Current, &tx.startup)
    }

    fn undo(&self, root: &Path) -> Result<bool> {
        let record = journal(root)?;
        if !exists(&record)? {
            return Ok(false);
        }
        let p = self.progress;
        p.stage(Stage::Recover);
        let tx: Transaction = load(&record)?;
        let work = adjacent(root, "work", &tx.id)?;
        validate(&work)?;
        validate(&root.join(RUNTIME))?;
        if tx.rollback {
            self.resume_rollback(root, &tx)?;
        } else if tx.retired_only {
            self.finish_retired(root, &work, &tx)?;
        } else {
            if !tx.retired.empty() {
                let original = adjacent(root, "0.1.x", &tx.id)?.join("data");
                retired::undo(&tx.retired, root, &original, &work, p)?;
            }
            if tx.publishing && exists(&root.join("v2"))? {
                validate(&root.join("v2"))?;
                let receipt: Receipt = load(&root.join(RECEIPT))?;
                if receipt.id != tx.id || receipt.log != tx.log {
                    return Err(Error::Recovery);
                }
                // We made this file empty. Anything in it was written by an old
                // version opened since, and is the only copy of those calls.
                let log = root.join(LOG);
                if !tx.log && exists(&log)? && fs::metadata(&log)?.len() == 0 {
                    remove(&log, p)?;
                }
                // Unpublish as a unit. A second crash during recursive deletion
                // cannot leave a partially deleted v2 without its receipt.
                if !exists(&work)? {
                    tree::work_directory(&work, root, p)?;
                }
                tree::rename(&root.join("v2"), &work.join("discard"), p)?;
            }
            if tx.publishing {
                remove(&root.join(PENDING), p)?;
                remove(&root.join(MARK), p)?;
            }
            cleanup(&work, p)?;
            p.checkpoint("startup.restore")?;
            self.host.restore(root, Version::Legacy, &tx.startup)?;
            // A previous recovery may already have discarded the staging tree.
            if let Some(proof) = tx.snapshot
                && exists(&adjacent(root, "0.1.x", &tx.id)?)?
            {
                failed::retain(root, &tx.id, proof, p);
            }
        }
        remove(&record, p)?;
        Ok(true)
    }
    fn finish(&self, root: &Path, result: Result<String>) -> Result<String> {
        if result.is_err() {
            self.undo(root).map_err(|_| Error::Recovery)?;
        }
        result
    }
}

fn retired_report(plan: &retired::Plan) -> String {
    if plan.notes.is_empty() {
        "Already upgraded.\n".into()
    } else {
        format!("Already upgraded.\n{}\n", plan.notes.join("\n"))
    }
}

impl Upgrade for Migration<'_> {
    fn import_legacy(&self, check_only: bool) -> Result<String> {
        self.progress.stage(Stage::Locate);
        let Some(root) = self.source.locate()? else {
            return Ok("No legacy data found.\n".into());
        };
        validate(&root)?;
        let record = journal(&root)?;
        if exists(&record)? {
            if check_only {
                return Err(Error::Recovery);
            }
            let _lock = lock(&root)?;
            self.undo(&root)?;
            return Ok("Interrupted migration recovered.\n".into());
        }
        validate(&root.join(RUNTIME))?;
        if exists(&root.join(MARK))? {
            validate(&root.join("v2"))?;
            let _: Receipt = load(&root.join(RECEIPT))?;
            if !exists(&root.join(PENDING))? {
                return Err(Error::Conflict);
            }
            return self.retry_retired(&root, check_only);
        }
        let plan = self.preview(&root)?;
        if check_only {
            return Ok(format!("Legacy preview. No changes.\n{}\n", plan.report()));
        }
        drop(plan);
        let _lock = lock(&root)?;
        if exists(&record)? || exists(&root.join(MARK))? {
            return Err(Error::Busy);
        }
        let tx = self.begin(&root, false)?;
        self.finish(&root, self.upgrade(&root, tx))
    }
    fn recover(&self) -> Result<bool> {
        let Some(root) = self.source.locate()? else {
            return Ok(false);
        };
        validate(&root)?;
        if !exists(&journal(&root)?)? {
            return Ok(false);
        }
        let _lock = lock(&root)?;
        self.undo(&root)
    }
    fn rollback(&self) -> Result<String> {
        let root = self.source.locate()?.ok_or(Error::NotUpgraded)?;
        validate(&root)?;
        let _lock = lock(&root)?;
        if self.undo(&root)? {
            return Ok("Interrupted migration recovered.\n".into());
        }
        if !exists(&root.join(MARK))? {
            return Err(Error::NotUpgraded);
        }
        self.finish(&root, self.revert(&root))
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/migrate_lease.rs"]
mod tests;

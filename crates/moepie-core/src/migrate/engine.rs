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
const RECEIPT: &str = "v2/migration.json";
const LOG: &str = "usage.jsonl";
const LIMIT: Duration = Duration::from_secs(30);

#[derive(Serialize, Deserialize)]
pub(super) struct Receipt {
    pub id: String,
    pub manifest: String,
    pub startup_hash: String,
    pub provider_hash: String,
    pub runtime: bool,
    pub gate: bool,
    pub log: bool,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Transaction {
    pub id: String,
    pub rollback: bool,
    pub startup: Vec<u8>,
    pub runtime: bool,
    pub gate: bool,
    pub log: bool,
    pub publishing: bool,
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

pub(super) fn remove(path: &Path) -> Result<()> {
    if exists(path)? {
        fs::remove_file(path)?;
        tree::sync_parent(path)?;
    }
    Ok(())
}

pub(super) fn cleanup(path: &Path) -> Result<()> {
    if exists(path)? {
        validate(path)?;
        fs::remove_dir_all(path)?;
        tree::sync_parent(path)?;
    }
    Ok(())
}

fn lock(root: &Path) -> Result<FileLock> {
    let path = sibling(root, ".moepie-upgrade.lock")?;
    exists(&path)?;
    FileLock::take(&path, Duration::ZERO)
        .ok()
        .filter(FileLock::cross_process)
        .ok_or(Error::Busy)
}

struct Preview {
    files: Manifest,
    config: Converted,
    counts: Counts,
}
impl Preview {
    fn report(&self) -> String {
        let c = &self.config;
        let u = &self.counts;
        format!(
            "Providers: {}. Keys: {}. Isolated: {}.\nUsage: {} records, {} bad lines skipped. Input {}, output {}, cache read {}, cache write {}, recorded cost {} USD ({} priced).\nPreserved in place: settings, groups, gateway keys (8b), sign-ins (T2-2), plugins (T2-1), agent state, profiles and library (T4), discovery, quotas and other files. Rebuildable caches excluded.\n{}",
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
        let files = tree::walk(root)?;
        if exists(&root.join("v2"))? || exists(&root.join(PENDING))? || exists(&root.join(MARK))? {
            return Err(Error::Conflict);
        }
        let config = provider::convert(root)?;
        let counts = ledger::scan(root, None, &config, self.progress)?;
        let mut required = tree::size(&files)
            .saturating_mul(4)
            .saturating_add(counts.calls.saturating_mul(2048))
            .saturating_add(16 << 20);
        for step in self.steps {
            required = required.saturating_add(step.check(root)?);
        }
        if self.host.available(root)? < required {
            return Err(Error::Space);
        }
        Ok(Preview {
            files,
            config,
            counts,
        })
    }
    pub(super) fn begin(&self, root: &Path, rollback: bool) -> Result<Transaction> {
        let version = if rollback {
            Version::Current
        } else {
            Version::Legacy
        };
        let startup = self.host.startup(root, version)?;
        Ok(Transaction {
            id: unique()?,
            rollback,
            startup,
            runtime: exists(&root.join(".moepie-runtime"))?,
            gate: exists(&root.join(".moepie-runtime/gate"))?,
            log: exists(&root.join(LOG))?,
            publishing: false,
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
            if tx.rollback {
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
        // The live application could have appended calls during the preview.
        // Freeze the post-stop tree under the same gate as datamove.Enter.
        let runtime = root.join(".moepie-runtime");
        if !tx.runtime {
            tree::directory(&runtime, p)?;
        }
        validate(&runtime)?;
        let gate = runtime.join("gate");
        exists(&gate)?;
        p.checkpoint("gate.lock")?;
        let _gate = FileLock::take(&gate, Duration::ZERO)
            .ok()
            .filter(FileLock::cross_process)
            .ok_or(Error::Busy)?;
        for item in fs::read_dir(&runtime)? {
            let item = item?;
            if item.file_name().to_string_lossy().starts_with("run-") {
                let path = item.path();
                exists(&path)?;
                fs::File::open(path)?.try_lock().map_err(|_| Error::Busy)?;
            }
        }
        p.checkpoint("gate.locked")?;
        let mut plan = self.plan(root)?;
        if !tx.gate {
            plan.files.remove(Path::new(".moepie-runtime/gate"));
        }
        if !tx.runtime {
            plan.files.remove(Path::new(".moepie-runtime"));
        }
        tx.log = exists(&root.join(LOG))?;
        p.stage(Stage::Snapshot);
        let snapshot = adjacent(root, "0.1.x", &tx.id)?;
        let work = adjacent(root, "work", &tx.id)?;
        tree::directory(&work, p)?;
        let partial = work.join("snapshot");
        tree::directory(&partial, p)?;
        let source = partial.join("data");
        tree::snapshot(root, &source, &plan.files, p)?;
        let manifest = partial.join("manifest.json");
        tree::put(&manifest, &json(&plan.files)?, p)?;
        tree::put(&partial.join("startup.json"), &json(&tx.startup)?, p)?;
        let receipt = Receipt {
            id: tx.id.clone(),
            manifest: tree::hash(&manifest)?,
            startup_hash: tree::hash(&partial.join("startup.json"))?,
            provider_hash: String::new(),
            runtime: tx.runtime,
            gate: tx.gate,
            log: tx.log,
        };
        tree::rename(&partial, &snapshot, p)?;
        p.stage(Stage::Install);
        tx.publishing = true;
        tree::atomic(&journal(root)?, &json(&tx)?, p)?;
        let report = format!(
            "Legacy import complete.\n{}\nPermanent private snapshot beside the data directory: moepie-0.1.x-{} ({} bytes of data). Contains credentials. Keep it private.\n",
            plan.report(),
            tx.id,
            tree::size(&plan.files)
        );
        self.install(&snapshot.join("data"), &work, &plan, receipt, &report)?;
        let v2 = root.join("v2");
        tree::rename(&work.join("v2"), &v2, p)?;
        p.stage(Stage::Verify);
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
        ledger::verify(&v2, &plan.counts)?;
        p.checkpoint("verify.extensions")?;
        for step in self.steps {
            step.verify(&v2)?;
        }
        // 6a opens a sibling export. Link the verified database's export to
        // the original only after verification so import never rewrites it.
        let log = v2.join(LOG);
        if tx.log {
            p.checkpoint("export.detach")?;
            remove(&log)?;
            p.checkpoint("export.link")?;
            fs::hard_link(root.join(LOG), &log)?;
        } else {
            p.checkpoint("export.create")?;
            fs::hard_link(&log, root.join(LOG))?;
        }
        p.checkpoint("export.linked")?;
        tree::sync_parent(&log)?;
        tree::sync_parent(&root.join(LOG))?;
        if tree::walk(&snapshot.join("data"))? != plan.files {
            return Err(Error::Verify);
        }
        p.stage(Stage::Mark);
        for name in [PENDING, MARK] {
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
        p.checkpoint("work.cleanup")?;
        cleanup(&work)?;
        p.checkpoint("commit.before")?;
        remove(&journal(root)?)?;
        Ok(report)
    }

    fn install(
        &self,
        source: &Path,
        work: &Path,
        plan: &Preview,
        mut receipt: Receipt,
        report: &str,
    ) -> Result<()> {
        let p = self.progress;
        let v2 = work.join("v2");
        tree::directory(&v2, p)?;
        let config = &plan.config;
        let providers = v2.join("providers.json");
        tree::put(&providers, &config.bytes, p)?;
        receipt.provider_hash = tree::hash(&providers)?;
        tree::put(&v2.join("key-ids.json"), &json(&config.links)?, p)?;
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
            remove(&v2.join(LOG))?;
            tree::stream(&source.join(LOG), &v2.join(LOG), p)?;
        }
        for step in self.steps {
            step.install(source, &v2)?;
        }
        tree::put(&work.join(RECEIPT), &json(&receipt)?, p)?;
        tree::put(&v2.join("migration.txt"), report.as_bytes(), p)?;
        tree::directory(&work.join(".moepie-runtime"), p)?;
        tree::put(
            &work.join(PENDING),
            b"Upgraded to Moepie 0.2. Run moepie rollback to return to 0.1.x.\n",
            p,
        )?;
        tree::put(
            &work.join(MARK),
            b"{\"version\":\"0.2.0\",\"rollback\":\"moepie rollback\"}\n",
            p,
        )
    }

    fn undo(&self, root: &Path) -> Result<bool> {
        let record = journal(root)?;
        if !exists(&record)? {
            return Ok(false);
        }
        self.progress.stage(Stage::Recover);
        let tx: Transaction = load(&record)?;
        let work = adjacent(root, "work", &tx.id)?;
        validate(&work)?;
        validate(&root.join(".moepie-runtime"))?;
        if tx.rollback {
            self.resume_rollback(root, &tx)?;
        } else {
            if tx.publishing && exists(&root.join("v2"))? {
                validate(&root.join("v2"))?;
                let receipt: Receipt = load(&root.join(RECEIPT))?;
                if receipt.id != tx.id || receipt.log != tx.log {
                    return Err(Error::Recovery);
                }
                if !tx.log {
                    remove(&root.join(LOG))?;
                }
                // Unpublish as a unit. A second crash during recursive deletion
                // cannot leave a partially deleted v2 without its receipt.
                if !exists(&work)? {
                    tree::directory(&work, self.progress)?;
                }
                tree::rename(&root.join("v2"), &work.join("discard"), self.progress)?;
            }
            if tx.publishing {
                remove(&root.join(PENDING))?;
                remove(&root.join(MARK))?;
            }
            if !tx.gate {
                remove(&root.join(".moepie-runtime/gate"))?;
            }
            if !tx.runtime && exists(&root.join(".moepie-runtime"))? {
                fs::remove_dir(root.join(".moepie-runtime"))?;
            }
            cleanup(&work)?;
            self.host.restore(root, Version::Legacy, &tx.startup)?;
        }
        remove(&record)?;
        Ok(true)
    }
    fn finish(&self, root: &Path, result: Result<String>) -> Result<String> {
        if result.is_err() {
            self.undo(root).map_err(|_| Error::Recovery)?;
        }
        result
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
        validate(&root.join(".moepie-runtime"))?;
        if exists(&root.join(MARK))? {
            validate(&root.join("v2"))?;
            let _: Receipt = load(&root.join(RECEIPT))?;
            if !exists(&root.join(PENDING))? {
                return Err(Error::Conflict);
            }
            return Ok("Already upgraded.\n".into());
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

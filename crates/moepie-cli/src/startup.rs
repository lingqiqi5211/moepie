//! All storage admission and migration calls run before entering Tokio.
use crate::output;
use moepie_core::{
    access::{self, KeyStore},
    clock::SystemClock,
    gateway_settings::GatewaySettings,
    migrate::{Data, Environment, Host, Lease, Migration, Progress, Result, Stage, Step, Upgrade},
};
use moepie_server::live::Runtime;
use std::{io, sync::Arc};

pub struct Console;
impl Progress for Console {
    fn stage(&self, stage: Stage) {
        eprintln!("migration: {stage:?}");
    }
    fn checkpoint(&self, operation: &'static str) -> Result<()> {
        if operation == "snapshot.cleanup.warning" {
            eprintln!("migration: failed snapshot cleanup incomplete, check private backups");
        }
        Ok(())
    }
    fn usage(&self, bytes: u64, total: u64) {
        eprintln!("usage: {bytes}/{total} bytes");
    }
}

pub struct Installation<'a> {
    pub paths: &'a Environment,
    pub host: &'a dyn Host,
    pub progress: &'a dyn Progress,
    pub steps: &'a [&'a dyn Step],
}

impl Installation<'_> {
    pub fn migration(&self) -> Migration<'_> {
        Migration {
            source: self.paths,
            host: self.host,
            progress: self.progress,
            credentials: None,
            steps: self.steps,
        }
    }
    fn require_steps(&self) -> io::Result<()> {
        if self.steps.is_empty() {
            return Err(io::Error::other(
                "Found 0.1.x data. This build cannot migrate gateway settings and keys yet. No data was imported.",
            ));
        }
        Ok(())
    }
    pub fn explicit(&self, cmd: &crate::Command) -> io::Result<()> {
        let job = self.migration();
        if let crate::Command::ImportLegacy { check } = cmd {
            if !check && job.recover().map_err(io::Error::other)? {
                return output("Interrupted migration recovered.\n");
            }
            match self.paths.data().map_err(io::Error::other)?.1 {
                Data::Current => return output("Already upgraded.\n"),
                Data::Legacy if !check => self.require_steps()?,
                _ => (),
            }
        }
        let report = crate::migration(cmd, &job)
            .ok_or_else(|| io::Error::other("expected a migration command"))?;
        output(report.map_err(io::Error::other)?)
    }
    pub fn open(&self) -> io::Result<(Arc<Runtime>, Lease)> {
        let job = self.migration();
        if job.recover().map_err(io::Error::other)? {
            return Err(io::Error::other(
                "Interrupted migration recovered. Start moepie again.",
            ));
        }
        let (root, mut data) = self.paths.data_with_notice(|| {
            eprintln!("The adjacent data folder contains no Moepie files and was skipped. Place a .portable file beside the program to use it.");
        }).map_err(io::Error::other)?;
        if data == Data::Legacy {
            self.require_steps()?;
            output(job.import_legacy(false).map_err(io::Error::other)?)?;
            data = Data::Current;
        }
        let lease = job
            .admit(self.paths, &root, data)
            .map_err(io::Error::other)?;
        let clock = Arc::new(SystemClock);
        let setup = job.begin_setup(&root, data).map_err(io::Error::other)?;
        let runtime = if setup && !root.join("v2/gateway.json").try_exists()? {
            Runtime::create(&root, GatewaySettings::default(), clock)
        } else {
            Runtime::open(&root, clock)
        }
        .map_err(io::Error::other)?;
        if setup {
            self.progress
                .checkpoint("runtime.ready")
                .map_err(io::Error::other)?;
            match KeyStore::create(&root.join("v2").join(access::FILE_NAME)) {
                Ok(_) | Err(access::Error::Exists) => (),
                Err(e) => return Err(io::Error::other(e)),
            }
            self.progress
                .checkpoint("keys.ready")
                .map_err(io::Error::other)?;
            job.complete_setup(&root).map_err(io::Error::other)?;
        }
        Ok((Arc::new(runtime), lease))
    }
}

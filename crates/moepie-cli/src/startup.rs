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

/// Called only by the two process entry points. Untrusted input can only
/// disable this capability, never replace the security executable or issuer.
pub(crate) fn host_codex(
    home: &std::path::Path,
) -> io::Result<Option<moepie_core::accounts::codex::Codex>> {
    if std::env::var_os("MOEPIE_TEST_NO_HOST_ACCOUNTS").is_some() {
        return Ok(None);
    }
    let main = match std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()) {
        Some(value) => std::path::absolute(value)?,
        None => home.join(".codex"),
    };
    #[cfg(target_os = "macos")]
    let backend = Some(moepie_core::secrets::Security::system());
    #[cfg(not(target_os = "macos"))]
    let backend = None;
    Ok(Some(moepie_core::accounts::codex::Codex::isolated(
        home, main, backend,
    )))
}

pub(crate) fn host_antigravity(
    home: &std::path::Path,
) -> Option<moepie_core::accounts::antigravity::Cli> {
    if std::env::var_os("MOEPIE_TEST_NO_HOST_ACCOUNTS").is_some() {
        return None;
    }
    moepie_core::accounts::antigravity::Cli::find_local(home)
}

pub(crate) fn host_claude(
    root: &std::path::Path,
    home: &std::path::Path,
    codex: Option<moepie_core::accounts::codex::Codex>,
) -> io::Result<Runtime> {
    use moepie_core::accounts::claude::{Cli, Location};
    let clock = Arc::new(SystemClock);
    if std::env::var_os("MOEPIE_TEST_NO_HOST_ACCOUNTS").is_some() {
        return Runtime::open(root, clock).map_err(io::Error::other);
    }
    let config = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|s| !s.is_empty())
        .map(std::path::absolute)
        .transpose()?;
    #[cfg(target_os = "macos")]
    let security = Some(moepie_server::signin::claude::system_security());
    #[cfg(not(target_os = "macos"))]
    let security = None;
    let location =
        Location::home(home, config.as_deref(), security.clone()).map_err(io::Error::other)?;
    let cli = Cli {
        root: root.into(),
        executable: "claude".into(),
        opener: std::env::current_exe()?,
        security,
        loopback: true,
    };
    let copilot = std::env::var_os("COPILOT_HOME")
        .filter(|s| !s.is_empty())
        .map(std::path::absolute)
        .transpose()?
        .unwrap_or_else(|| home.join(".copilot"));
    Runtime::with_local_accounts(root, clock, codex, location, cli)
        .map(|runtime| runtime.with_copilot_cli(copilot))
        .map_err(io::Error::other)
}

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
        self.open_with(None, None)
    }
    pub fn open_production(&self) -> io::Result<(Arc<Runtime>, Lease)> {
        let home = &self.paths.home;
        self.open_with(host_codex(home)?, host_antigravity(home))
    }
    fn open_with(
        &self,
        local: Option<moepie_core::accounts::codex::Codex>,
        agy: Option<moepie_core::accounts::antigravity::Cli>,
    ) -> io::Result<(Arc<Runtime>, Lease)> {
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
        let setup = job.begin_setup(&root, data).map_err(io::Error::other)?;
        if setup && !root.join("v2/gateway.json").try_exists()? {
            moepie_core::gateway_settings::Inputs::initialize(&root, GatewaySettings::default())
                .map_err(io::Error::other)?;
        }
        let runtime = match local {
            Some(local) => host_claude(&root, &self.paths.home, Some(local))?,
            None => Runtime::open(&root, Arc::new(SystemClock)).map_err(io::Error::other)?,
        };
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
        let runtime = match agy {
            Some(cli) => runtime.with_antigravity(cli),
            None => runtime,
        };
        Ok((Arc::new(runtime), lease))
    }
}

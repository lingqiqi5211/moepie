//! Environment shared by bun add and the host. The caller supplies its
//! proxy-adjusted environment, or a sandbox environment in tests.
use super::{Launch, Limits, Logger};
use crate::{
    fs_store::{self, Access},
    proc::Command as ChildCommand,
};
use std::{
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone)]
pub struct Environment {
    pub root: PathBuf,
    pub cache: PathBuf,
    pub vars: Vec<(OsString, OsString)>,
}

impl Environment {
    pub fn get(&self, key: &str) -> Option<&OsStr> {
        self.vars
            .iter()
            .rev()
            .find(|(k, v)| {
                k.eq_ignore_ascii_case(OsStr::new(key)) && !v.to_string_lossy().trim().is_empty()
            })
            .map(|(_, v)| v.as_os_str())
    }
    // These inputs configure the downloader. None are ambient inputs to a
    // plugin, Git, or an executable probe. The installer sets a clean URL.
    pub(super) fn download_variable(key: &OsStr) -> bool {
        [
            "GITHUB_TOKEN",
            "GH_TOKEN",
            "BUN_CONFIG_REGISTRY",
            "NPM_CONFIG_REGISTRY",
        ]
        .iter()
        .any(|name| key.eq_ignore_ascii_case(OsStr::new(name)))
    }
    pub fn command(&self, exe: &Path, dir: &Path) -> ChildCommand {
        let mut cmd = ChildCommand::new(exe).current_dir(dir).env_clear();
        for (key, value) in &self.vars {
            if !Self::download_variable(key) {
                cmd = cmd.env(key, value);
            }
        }
        // Bun >=1.4.2 reads Windows machine and user stores, macOS trust
        // settings, or OpenSSL's bundle and certificate directory itself.
        if self.get("NODE_USE_SYSTEM_CA").is_none() {
            cmd = cmd.env("NODE_USE_SYSTEM_CA", "1");
        }
        if self.get("NODE_EXTRA_CA_CERTS").is_none()
            && let Some(bundle) = self.bundle()
        {
            cmd = cmd.env("NODE_EXTRA_CA_CERTS", bundle);
        }
        cmd.env(
            "BUN_INSTALL_CACHE_DIR",
            self.cache.join("bun/install-cache"),
        )
        .env("BUN_DISABLE_TELEMETRY", "1")
    }
    fn bundle(&self) -> Option<PathBuf> {
        if let Some(file) = self.get("SSL_CERT_FILE") {
            return Some(file.into());
        }
        if cfg!(any(windows, target_os = "macos")) || self.get("SSL_CERT_DIR").is_some() {
            return None;
        }
        [
            "/etc/ssl/certs/ca-certificates.crt",
            "/etc/pki/tls/certs/ca-bundle.crt",
            "/etc/ssl/ca-bundle.pem",
            "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
            "/etc/pki/tls/cacert.pem",
            "/etc/ssl/cert.pem",
        ]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
    }
    pub fn launch(&self, exe: PathBuf, log: Logger) -> io::Result<Launch> {
        let mut env = self.clone();
        env.vars.retain(|(key, _)| !Self::download_variable(key));
        let public_only = crate::accounts::discovery_disabled(&env.root).unwrap_or(true);
        let directory = env.cache.join("plugin-host/v1");
        fs::create_dir_all(&env.root)?;
        macro_rules! embed {
            ($($file:literal),+) => {$(fs_store::write_atomic(&directory.join($file), include_bytes!(concat!("../../../../plugin-host/src/",$file)),Access::Private)?;)+};
        }
        embed!(
            "main.ts",
            "loader.ts",
            "pi-loader.ts",
            "pi-login.ts",
            "pi-ui.ts",
            "pi-provider.ts",
            "pi-input.ts",
            "pi-answer.ts",
            "lifetime.ts",
            "context.ts",
            "auth.ts",
            "auth-commit.ts",
            "accounts.ts",
            "seat.ts",
            "refresh.ts",
            "renew-lock.ts",
            "pipes.ts",
            "calls.ts",
            "login.ts",
            "login-revision.ts",
            "settle.ts",
            "transport.ts",
            "checkin-binding.ts",
            "legacy-checkin-http.ts",
            "legacy-checkin.ts",
            "route.ts",
            "provider.ts",
            "public.ts",
            "projection.ts",
            "models.ts",
            "wire.ts"
        );
        fs_store::write_atomic(
            &directory.join("legacy-checkin-targets.json"),
            include_bytes!("../../../../configs/legacy-checkin-targets.json"),
            Access::Private,
        )?;
        let pin = super::bun::pin(&env.cache, &exe)?;
        let command = Arc::new(move || {
            let _keep_version = &pin;
            env.command(&exe, &env.root)
                .env(
                    "MOEPIE_PLUGIN_PUBLIC_ONLY",
                    if public_only { "1" } else { "0" },
                )
                .arg("--no-install")
                .arg(directory.join("main.ts"))
        });
        Ok(Launch {
            credentials: (!public_only).then(|| self.root.clone()),
            command,
            log,
            limits: Limits::default(),
        })
    }
}

pub fn heavy_bound(bytes: Option<u64>) -> u32 {
    bytes
        .filter(|v| *v > 0)
        .map_or(512, |v| (v >> 21).clamp(128, 512) as u32)
}

pub fn memory_limit(root: &Path) -> Option<u64> {
    let mut limit = fs::read_to_string(root.join("proc/meminfo"))
        .ok()
        .and_then(|s| {
            s.lines().find_map(|l| {
                l.strip_prefix("MemTotal:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()?
                    .checked_mul(1024)
            })
        })
        .filter(|n| *n > 0);
    let base = root.join("sys/fs/cgroup");
    let groups = fs::read_to_string(root.join("proc/self/cgroup")).unwrap_or_default();
    for line in groups.lines().take(256) {
        let mut parts = line.splitn(3, ':');
        let (Some(hierarchy), Some(names), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let v2 = hierarchy == "0" && names.is_empty();
        if !v2 && !names.split(',').any(|name| name == "memory") {
            continue;
        }
        let mut dir = if v2 {
            base.clone()
        } else {
            base.join("memory")
        };
        let top = dir.clone();
        for part in path.split('/').take(256) {
            match part {
                "" | "." => {}
                ".." => {
                    if dir != top {
                        dir.pop();
                    }
                }
                p if !p.contains(['\\', ':']) => dir.push(p),
                _ => {}
            }
        }
        let files: &[_] = if v2 {
            &["memory.max", "memory.high"]
        } else {
            &["memory.limit_in_bytes"]
        };
        loop {
            for name in files {
                if let Some(n) = fs::read_to_string(dir.join(name))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .filter(|n| *n > 0)
                {
                    limit = Some(limit.map_or(n, |l| l.min(n)));
                }
            }
            if dir == top || !dir.pop() {
                break;
            }
        }
    }
    limit
}

use super::*;
use crate::fs_store::Access;
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha512};
use std::fs;
use tokio::sync::Semaphore;

// Bun edits one shared package.json and lockfile. Serialize the whole edit,
// including the first manifest and the saved spec, across Store instances.
static INSTALL: Semaphore = Semaphore::const_new(1);
const FILES: [&str; 5] = [
    "index.ts",
    "index.tsx",
    "index.js",
    "index.mjs",
    "index.cjs",
];

#[derive(Debug, thiserror::Error)]
#[error("Bun {op} failed: {reason}")]
struct BunFailure {
    op: String,
    reason: String,
    held: bool,
    missing: bool,
}

fn classify(op: &str, bytes: &[u8]) -> io::Error {
    static ANSI: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-9;]*[a-zA-Z]").expect("ANSI escapes"));
    let stderr = String::from_utf8_lossy(bytes);
    let text = ANSI.replace_all(&stderr, "");
    let held = [
        "minimum-release-age",
        "minimumReleaseAge",
        "minimum release age",
    ]
    .iter()
    .any(|key| text.contains(key));
    let missing = !held && text.contains("No version matching");
    let reason = if held {
        "blocked by minimum-release-age".into()
    } else {
        let tail = text
            .lines()
            .rev()
            .take(6)
            .map(diagnostic)
            .collect::<Vec<_>>()
            .join(" ");
        diagnostic(&tail)
    };
    io::Error::other(BunFailure {
        op: op.into(),
        reason,
        held,
        missing,
    })
}
fn failure(error: &io::Error) -> Option<&BunFailure> {
    error.get_ref()?.downcast_ref()
}

impl Store {
    pub fn installed(&self, spec: &str) -> Option<String> {
        let file = self.target(spec).ok()?.join("package.json");
        json(&file)?["version"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(String::from)
    }
    fn manifest(&self) -> io::Result<()> {
        self.check_bun_files()?;
        let file = self.dir.join("package.json");
        let Some(data) = fs_store::read(&file)? else {
            return fs_store::write_atomic(
                &file,
                br#"{"name":"magpie-plugins","private":true}"#,
                Access::Private,
            );
        };
        let mut stream = serde_json::Deserializer::from_slice(&data).into_iter::<Config>();
        let Some(Ok(doc)) = stream.next() else {
            return Err(io::Error::other("unreadable plugin manifest"));
        };
        let end = stream.byte_offset();
        if !data[end..].iter().all(u8::is_ascii_whitespace) {
            fs_store::write_atomic(&file.with_extension("json.broken"), &data, Access::Private)?;
            fs_store::write_atomic(&file, &data[..end], Access::Private)?;
        }
        self.strip_git_users(&doc, &data[..end])
    }
    pub(super) async fn command(
        &self,
        bun: &Path,
        op: &str,
        spec: &str,
        registry: Option<&str>,
    ) -> io::Result<()> {
        self.manifest()?;
        let command = || {
            let mut cmd = self.runtime.env.command(bun, &self.dir);
            if let Some(registry) = registry {
                let base = format!("{}/", registry.trim_end_matches('/'));
                cmd = cmd
                    .env("BUN_CONFIG_REGISTRY", &base)
                    .env("NPM_CONFIG_REGISTRY", base);
            }
            cmd
        };
        let stale = self.stale_dist();
        if !stale.is_empty() {
            // Repair all stale resolutions together. The original command still
            // reports any installation problem the repair could not resolve.
            let _ = command()
                .args(["update", "--ignore-scripts"])
                .args(stale)
                .output(Duration::from_secs(120))
                .await;
            self.manifest()?;
        }
        self.finish_command(command().args([op, "--ignore-scripts", spec]), op)
            .await
    }
    async fn uninstall(&self, bun: &Path, name: &str) -> io::Result<()> {
        self.manifest()?;
        let cmd = self.runtime.env.command(bun, &self.dir).args([
            "remove",
            "--offline",
            "--ignore-scripts",
            name,
        ]);
        self.finish_command(cmd, "remove").await
    }
    async fn finish_command(&self, cmd: crate::proc::Command, op: &str) -> io::Result<()> {
        let result = cmd.output(Duration::from_secs(120)).await;
        self.manifest()?;
        let output = result?;
        if output.status.success() {
            self.prune_dist();
            return Ok(());
        }
        Err(classify(op, &output.stderr))
    }
    async fn install(&self, spec: &str) -> io::Result<PathBuf> {
        let name = package(spec);
        if !git(spec) && (!valid_name(name) || spec[name.len()..].contains(['/', ':', '\\'])) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let exe = self.runtime.ready().await?;
        let reg = self.package_registry(name).await?;
        let base = reg.bun_default.as_deref();
        let mut result = self.command(&exe, "add", spec, base).await;
        if reg.mirror
            && result
                .as_ref()
                .is_err_and(|e| failure(e).is_some_and(|f| f.missing))
        {
            result = self
                .command(&exe, "add", spec, Some(&self.runtime.sources.npm))
                .await;
        }
        if let Err(error) = result {
            if !name.starts_with("@magpie-community/")
                || failure(&error).is_none_or(|f| f.held)
                || self.runtime.sources.dist.is_empty()
            {
                return Err(error);
            }
            let path = self
                .dist(spec)
                .await
                .map_err(|e| io::Error::other(format!("{error}. Community package: {e}")))?;
            self.command(&exe, "add", &path, base).await?;
        }
        self.prune_cache();
        Ok(exe)
    }
    async fn dist(&self, spec: &str) -> io::Result<String> {
        let name = package(spec);
        let base = &self.runtime.sources.dist;
        let index = self
            .runtime
            .bytes(&format!("{base}/index.json"), 16 << 20)
            .await?;
        let data: Value = serde_json::from_slice(&index).map_err(|_| io::ErrorKind::InvalidData)?;
        let pkg = &data["packages"][name];
        let v = match &spec[name.len()..] {
            "" | "@latest" => pkg["latest"].as_str().unwrap_or_default(),
            v => v.trim_start_matches('@'),
        };
        let item = &pkg["versions"][v];
        let file = item["file"]
            .as_str()
            .and_then(|s| s.strip_prefix("tgz/"))
            .filter(|s| dist::archive(s))
            .ok_or(io::ErrorKind::InvalidData)?;
        let bytes = self
            .runtime
            .bytes(&format!("{base}/tgz/{file}"), 64 << 20)
            .await?;
        if item["integrity"] != format!("sha512-{}", STANDARD.encode(Sha512::digest(&bytes))) {
            return Err(io::Error::other("tarball integrity mismatch"));
        }
        let dist = self.dir.join("dist");
        fs::create_dir_all(&dist)?;
        if !bun::directory(&dist)
            || dist
                .join(file)
                .symlink_metadata()
                .is_ok_and(|m| !m.is_file())
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        fs_store::write_atomic(&dist.join(file), &bytes, Access::Private)?;
        Ok(format!("./dist/{file}"))
    }
    pub async fn add(&self, raw: &str, list: Option<&[Listing]>) -> io::Result<Entry> {
        self.add_exact(&resolve(raw, list)?).await
    }
    pub async fn add_exact(&self, raw: &str) -> io::Result<Entry> {
        let _permit = INSTALL.acquire().await.map_err(io::Error::other)?;
        let mut spec = clean_spec(raw)?;
        let before = self
            .read()?
            .plugins
            .into_iter()
            .map(|e| (self.name(&e.spec), e.spec))
            .collect::<BTreeMap<_, _>>();
        let bun = if local(&spec) {
            spec = self.target(&spec)?.to_string_lossy().into_owned();
            None
        } else {
            if !git(&spec) && package(&spec) == spec {
                spec.push_str("@latest");
            }
            Some(self.install(&spec).await?)
        };
        let target = self.target(&spec)?;
        let name = self.name(&spec);
        if !loadable(&target) {
            if !before.contains_key(&name)
                && let Some(exe) = bun
            {
                let _ = self.uninstall(&exe, &name).await;
            }
            return Err(io::Error::other("package has no plugin entry"));
        }
        self.change(|list| {
            if let Some(old) = list
                .plugins
                .iter_mut()
                .find(|e| e.spec == spec || before.get(&name) == Some(&e.spec))
            {
                for chosen in list.prefer.values_mut().filter(|s| **s == old.spec) {
                    *chosen = spec.clone();
                }
                old.spec = spec;
                old.clone()
            } else {
                let added = Entry {
                    spec,
                    ..Entry::default()
                };
                list.plugins.push(added.clone());
                added
            }
        })
    }
    pub async fn remove(&self, spec: &str) -> io::Result<()> {
        let _permit = INSTALL.acquire().await.map_err(io::Error::other)?;
        let spec = self
            .read()?
            .plugins
            .into_iter()
            .find(|e| e.spec == spec || self.name(&e.spec) == spec)
            .ok_or(io::ErrorKind::NotFound)?
            .spec;
        if !local(&spec) && self.installed(&spec).is_some() {
            let exe = self.runtime.ready_local().await?.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "no installed Bun for offline plugin removal",
                )
            })?;
            self.uninstall(&exe, &self.name(&spec)).await?;
        }
        self.change(|list| {
            list.plugins.retain(|e| e.spec != spec);
            list.prefer.retain(|_, s| s != &spec);
        })
    }
    pub(super) async fn lock_entry(
        &self,
        spec: &str,
    ) -> io::Result<tokio::sync::SemaphorePermit<'static>> {
        let permit = INSTALL.acquire().await.map_err(io::Error::other)?;
        if !self.read()?.plugins.iter().any(|e| e.spec == spec) {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(permit)
    }
    pub(super) async fn reinstall(&self, spec: &str, version: Option<&str>) -> io::Result<()> {
        let _permit = self.lock_entry(spec).await?;
        // A queued check or an old UI action can race a newer installation.
        // Re-read under the same permit as the Bun edit. Explicit adds and
        // repairs do not use the update-only version constraint.
        let requested = if let Some(v) = version {
            let have = self.installed(spec).ok_or(io::ErrorKind::NotFound)?;
            if !npm_version::newer(v, &have) {
                return Err(io::Error::other(
                    "npm update is no longer newer than the installed version",
                ));
            }
            format!("{}@{v}", package(spec))
        } else {
            spec.to_owned()
        };
        self.install(&requested).await?;
        if let Some(v) = version
            && self.installed(spec).as_deref() != Some(v)
        {
            return Err(io::Error::other("requested version was not installed"));
        }
        // Only a manual update can reach this point with a version pin.
        if version.is_some() && !matches!(&spec[package(spec).len()..], "" | "@latest") {
            let latest = format!("{}@latest", package(spec));
            self.change(|list| {
                if let Some(entry) = list.plugins.iter_mut().find(|e| e.spec == spec) {
                    entry.spec.clone_from(&latest);
                    for chosen in list.prefer.values_mut().filter(|v| *v == spec) {
                        chosen.clone_from(&latest);
                    }
                }
            })?;
        }
        Ok(())
    }
    fn prune_cache(&self) {
        let bun = self.runtime.env.cache.join("bun");
        let root = bun.join("install-cache");
        if !bun::directory(&self.runtime.env.cache)
            || !bun::directory(&bun)
            || !bun::directory(&root)
        {
            return;
        }
        let mut dirs = vec![(root, String::new())];
        while let Some((dir, scope)) = dirs.pop() {
            let Ok(items) = fs::read_dir(dir) else {
                continue;
            };
            for item in items.take(4096).flatten() {
                if !bun::directory(&item.path()) {
                    continue;
                }
                let name = item.file_name().to_string_lossy().into_owned();
                if scope.is_empty() && name.starts_with('@') && !name.contains("@@") {
                    dirs.push((item.path(), format!("{name}/")));
                    continue;
                }
                let Some((pkg, rest)) = name.split_once('@') else {
                    continue;
                };
                let Some((version, _)) = rest.split_once("@@") else {
                    continue;
                };
                let pkg = format!("{scope}{pkg}");
                if valid_name(&pkg) && self.installed(&pkg).is_some_and(|v| v != version) {
                    let _ = fs::remove_dir_all(item.path());
                }
            }
        }
    }
}
fn loadable(dir: &Path) -> bool {
    if dir.is_file() {
        return true;
    }
    if FILES.iter().any(|file| dir.join(file).is_file()) {
        return true;
    }
    json(&dir.join("package.json")).is_some_and(|p| {
        ["main", "exports", "pi", "magpie"]
            .iter()
            .any(|k| !p[*k].is_null())
    })
}

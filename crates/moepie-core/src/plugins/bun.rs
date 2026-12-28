//! Verified, file-backed Bun releases. Only a complete executable is published.
mod api;
mod cache;
mod release;
use super::environment::Environment;
use crate::fs_store::{self, Access, AppendFile};
use cache::prune;
pub(super) use cache::{directory, pin};
use release::Site;
use reqwest::Client;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};
use tokio::sync::Semaphore;

pub const VERSION: &str = "1.4.2";
pub const EXE: &str = if cfg!(windows) {
    "magpie-bun.exe"
} else {
    "magpie-bun"
};
const MAX_ZIP: u64 = 200 << 20;
const MAX_EXE: u64 = 384 << 20;
static DOWNLOAD: Semaphore = Semaphore::const_new(1);

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Sources {
    pub release: String,
    #[serde(default)]
    pub release_assets: String,
    pub mirror: String,
    #[serde(default)]
    pub mirror_assets: String,
    pub npm: String,
    pub npm_mirror: String,
    pub dist: String,
    pub repositories: BTreeMap<String, String>,
    pub market: String,
    pub market_mirror: String,
    pub npm_downloads: String,
    pub github_api: String,
    pub github_raw: String,
    pub checksums: BTreeMap<String, String>,
}
pub static SOURCES: LazyLock<Sources> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../plugin-host/sources.json"))
        .expect("release metadata")
});

pub fn target(os: &str, arch: &str, musl: bool) -> Option<String> {
    let arch = match arch {
        "aarch64" | "arm64" => "aarch64",
        "x86_64" | "amd64" => "x64",
        _ => return None,
    };
    let (os, abi) = match os {
        "macos" | "darwin" => ("darwin", ""),
        "linux" => ("linux", if musl { "-musl" } else { "" }),
        "android" => ("linux", "-android"),
        "windows" => ("windows", ""),
        _ => return None,
    };
    let baseline = if arch == "x64" && os != "darwin" {
        "-baseline"
    } else {
        ""
    };
    Some(format!("bun-{os}-{arch}{abi}{baseline}"))
}

pub fn version(s: &str) -> Option<[u64; 3]> {
    if !s.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let mut v = s.split('.');
    let nums = [
        v.next()?.parse().ok()?,
        v.next()?.parse().ok()?,
        v.next()?.parse().ok()?,
    ];
    v.next().is_none().then_some(nums)
}

#[derive(Clone)]
pub struct Runtime {
    pub env: Environment,
    pub client: Client,
    pub sources: Sources,
    pub mirror: bool,
    github: api::Tokens,
}

impl Runtime {
    pub fn new(env: Environment, client: Client) -> Self {
        Self::with_sources(env, client, SOURCES.clone())
    }

    /// The caller supplies the outbound client with redirects disabled. A
    /// source changed later must never receive the initial API's credentials.
    pub fn with_sources(env: Environment, client: Client, sources: Sources) -> Self {
        Self {
            env,
            client,
            github: api::Tokens::for_source(&sources.github_api),
            sources,
            mirror: false,
        }
    }
    pub(super) async fn downloads(&self) -> io::Result<crate::migrate::PluginDownloads> {
        let root = self.env.root.clone();
        tokio::task::spawn_blocking(move || crate::migrate::PluginDownloads::read(&root))
            .await
            .map_err(io::Error::other)?
    }
    pub fn platform(&self, os: &str, arch: &str, system: &Path) -> (PathBuf, Option<String>) {
        let root = self.env.cache.join("bun");
        // The same static binary and cache volume can move between Debian and Alpine.
        let musl = os == "linux"
            && ["lib/libc.musl-x86_64.so.1", "lib/libc.musl-aarch64.so.1"]
                .iter()
                .any(|loader| system.join(loader).exists());
        (
            if musl { root.join("musl") } else { root },
            target(os, arch, musl),
        )
    }
    pub fn root(&self) -> PathBuf {
        self.platform(std::env::consts::OS, std::env::consts::ARCH, Path::new("/"))
            .0
    }
    pub async fn ensure(&self) -> io::Result<PathBuf> {
        if let Some(path) = self.env.get("MAGPIE_BUN") {
            return Ok(path.into());
        }
        let _permit = DOWNLOAD.acquire().await.map_err(io::Error::other)?;
        self.ensure_locked().await
    }
    async fn ensure_locked(&self) -> io::Result<PathBuf> {
        if let Some(path) = self.installed_executable() {
            return Ok(path);
        }
        self.fetch(VERSION).await
    }
    fn installed_executable(&self) -> Option<PathBuf> {
        let root = self.root();
        let state = read_state(&root);
        state["current"]
            .as_str()
            .filter(|current| usable(&state, current))
            .and_then(|current| cached(&root, current))
            .or_else(|| cached(&root, VERSION))
    }
    /// Use an already installed Bun only after a failed download. Keep this
    /// separate from ensure so a caller can require a verified release.
    pub async fn ready(&self) -> io::Result<PathBuf> {
        let error = match self.ensure().await {
            Ok(exe) => return Ok(exe),
            Err(e) => e,
        };
        self.ready_local().await?.ok_or(error)
    }
    pub(super) async fn ready_local(&self) -> io::Result<Option<PathBuf>> {
        if let Some(path) = self.env.get("MAGPIE_BUN") {
            return Ok(Some(path.into()));
        }
        let _permit = DOWNLOAD.acquire().await.map_err(io::Error::other)?;
        if let Some(path) = self.installed_executable() {
            return Ok(Some(path));
        }
        let home = self
            .env
            .get(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(Path::new)
            .filter(|dir| dir.is_absolute());
        let root = self.root();
        let mut state = read_state(&root);
        let exe = EXE.trim_start_matches("magpie-");
        let candidates = self
            .env
            .get("PATH")
            .into_iter()
            .flat_map(std::env::split_paths)
            .filter(|dir| dir.is_absolute())
            .take(256)
            .map(|dir| dir.join(exe))
            .filter(|p| p.is_file())
            .take(4)
            .chain(
                home.map(|dir| dir.join(".bun/bin").join(exe))
                    .filter(|p| p.is_file()),
            );
        for file in candidates {
            let Some(v) = self.trial(&file).await else {
                continue;
            };
            if version(&v) < version(VERSION)
                || state["bad"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|n| n == &v))
            {
                continue;
            }
            let dir = root.join(&v);
            let copied = tokio::task::spawn_blocking(move || {
                fs::create_dir_all(&dir)?;
                let input = File::open(file)?;
                let size = input.metadata()?.len();
                publish(input, &dir, size)
            })
            .await
            .map_err(io::Error::other)??;
            if v != VERSION {
                state["current"] = v.into();
                save_state(&root, &state)?;
            }
            return Ok(Some(copied));
        }
        Ok(None)
    }
    async fn trial(&self, file: &Path) -> Option<String> {
        let root = self.root();
        fs::create_dir_all(&root).ok()?;
        let out = self
            .env
            .command(file, &root)
            .args(["--no-install", "-e", r#"
                const ctx = new (require('node:async_hooks').AsyncLocalStorage)();
                await ctx.run(1, async () => {
                    await Promise.resolve();
                    if (ctx.getStore() !== 1 || typeof fetch !== 'function' || !require('node:fs').existsSync(process.execPath)) process.exit(3);
                    console.log(Bun.version);
                });
            "#])
            .output(Duration::from_secs(10))
            .await
            .ok()?;
        let v = String::from_utf8(out.stdout).ok()?.trim().to_owned();
        (out.status.success() && version(&v).is_some()).then_some(v)
    }
    async fn fetch(&self, v: &str) -> io::Result<PathBuf> {
        let (root, target) =
            self.platform(std::env::consts::OS, std::env::consts::ARCH, Path::new("/"));
        let name = target.ok_or_else(|| io::Error::other("unsupported Bun platform"))?;
        let mirror = self.downloads().await?.mirror || self.mirror;
        let expected = if v == VERSION {
            self.sources.checksums.get(&name).cloned()
        } else {
            let suffix = format!("/bun-v{v}/SHASUMS256.txt");
            let response = self.release_response(Site::Official, &suffix).await?;
            let bytes = Self::bounded(response, 1 << 20).await?;
            String::from_utf8_lossy(&bytes).lines().find_map(|l| {
                let mut words = l.split_whitespace();
                let sum = words.next()?;
                (words.next()? == format!("{name}.zip")).then(|| sum.to_string())
            })
        }
        .ok_or_else(|| io::Error::other("missing release checksum"))?;
        let dir = root.join(v);
        fs::create_dir_all(&dir)?;
        let suffix = format!("/bun-v{v}/{name}.zip");
        let zip = if mirror && !self.sources.mirror.is_empty() {
            self.download(Site::Mirror, &suffix, &dir).await.ok()
        } else {
            None
        };
        let (zip, sum) = match zip {
            Some(file) => file,
            None => self.download(Site::Official, &suffix, &dir).await?,
        };
        if sum != expected {
            return Err(io::Error::other("Bun checksum mismatch"));
        }
        tokio::task::spawn_blocking(move || extract(&zip.0, &dir, &name))
            .await
            .map_err(io::Error::other)?
    }
    async fn response(&self, url: &str) -> io::Result<reqwest::Response> {
        self.client
            .get(url)
            .timeout(Duration::from_secs(120))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| io::Error::other(e.without_url()))
    }
    pub(super) async fn bytes(&self, url: &str, max: usize) -> io::Result<Vec<u8>> {
        let res = self.response(url).await?;
        Self::bounded(res, max).await
    }
    pub(super) async fn bounded(mut res: reqwest::Response, max: usize) -> io::Result<Vec<u8>> {
        let mut bytes = vec![];
        while let Some(chunk) = res
            .chunk()
            .await
            .map_err(|_| io::Error::other("interrupted download"))?
        {
            if bytes.len() + chunk.len() > max {
                return Err(io::Error::other("download too large"));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
    async fn download(&self, site: Site, suffix: &str, dir: &Path) -> io::Result<(Temp, String)> {
        let mut res = self.release_response(site, suffix).await?;
        let (tmp, mut file) = Temp::create(dir)?;
        let mut sha = Sha256::new();
        let mut size = 0;
        while let Some(chunk) = res
            .chunk()
            .await
            .map_err(|_| io::Error::other("interrupted Bun download"))?
        {
            size += chunk.len() as u64;
            if size > MAX_ZIP {
                return Err(io::Error::other("Bun archive too large"));
            }
            sha.update(&chunk);
            file.append(&chunk)?;
        }
        file.sync()?;
        Ok((tmp, format!("{:x}", sha.finalize())))
    }

    // Re-read under the release semaphore on both sides of the trial. Never
    // overwrite a newer selection or a concurrent update of `checked`.
    pub(super) async fn fallback(&self, failed: &Path) -> Option<PathBuf> {
        if self.env.get("MAGPIE_BUN").is_some() {
            return None;
        }
        let _permit = DOWNLOAD.acquire().await.ok()?;
        let root = self.root();
        let state = read_state(&root);
        let (_, previous) = rollback_pair(&root, &state, failed)?;
        cached(&root, previous)
    }

    pub(super) async fn rollback(&self, failed: &Path, restored: &Path) -> io::Result<()> {
        let _permit = DOWNLOAD.acquire().await.map_err(io::Error::other)?;
        let root = self.root();
        let mut state = read_state(&root);
        let Some((current, previous)) = rollback_pair(&root, &state, failed) else {
            return Ok(());
        };
        if root.join(previous).join(EXE) != restored {
            return Ok(());
        }
        let current = current.to_owned();
        let fields = state.as_object_mut().expect("state object");
        fields.remove("current");
        if let Some(prev) = fields.remove("previous").filter(|v| v != "") {
            fields.insert("current".into(), prev);
        }
        quarantine(&mut state, &current);
        save_state(&root, &state)?;
        prune(&root, &state);
        Ok(())
    }

    /// Scheduled checks need a managed executable already on disk. Unlike
    /// `ready`, this neither downloads nor migrates an older cache filename.
    pub fn upgrade_eligible(&self) -> bool {
        if self.env.get("MAGPIE_BUN").is_some() {
            return false;
        }
        let root = self.root();
        let state = read_state(&root);
        let available = |v: &str| {
            let dir = root.join(v);
            match fs::symlink_metadata(dir.join(EXE)) {
                Ok(file) => file.is_file() && file.len() > 0,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    fs::symlink_metadata(dir.join(EXE.trim_start_matches("magpie-")))
                        .is_ok_and(|file| file.is_file() && file.len() > 0)
                }
                Err(_) => false,
            }
        };
        state["current"]
            .as_str()
            .is_some_and(|v| usable(&state, v) && available(v))
            || available(VERSION)
    }

    /// A running host stays on its current executable until its owner reloads it.
    pub async fn check_upgrade(&self, now: jiff::Timestamp) -> io::Result<Option<String>> {
        if self.env.get("MAGPIE_BUN").is_some() {
            return Ok(None);
        }
        let url = format!(
            "{}/repos/oven-sh/bun/releases/latest",
            self.sources.github_api
        );
        let bytes = self.github_bytes(&url, 4 << 20).await?;
        #[derive(Deserialize)]
        struct Release {
            tag_name: String,
            published_at: String,
            draft: bool,
            prerelease: bool,
        }
        let release: Release =
            serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
        let v = release.tag_name.trim_start_matches("bun-v");
        if release.draft || release.prerelease || version(v).is_none() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let published: jiff::Timestamp = release
            .published_at
            .parse()
            .map_err(|_| io::ErrorKind::InvalidData)?;
        let age = Duration::from_secs((now.as_second() - published.as_second()).max(0) as u64);
        let root = self.root();
        {
            let _permit = DOWNLOAD.acquire().await.map_err(io::Error::other)?;
            let mut state = read_state(&root);
            state["checked"] = now.to_string().into();
            save_state(&root, &state)?;
            if age < Duration::from_secs(48 * 3600)
                || version(v) <= version(VERSION)
                || state["current"].as_str().is_some_and(|current| {
                    usable(&state, current)
                        && version(current) >= version(v)
                        && cached(&root, current).is_some()
                })
                || state["bad"]
                    .as_array()
                    .is_some_and(|bad| bad.iter().any(|n| n == v))
            {
                return Ok(None);
            }
        }
        let chosen = self.upgrade(v, age).await?;
        Ok((chosen == root.join(v).join(EXE)).then(|| v.into()))
    }

    /// The release feed supplies its own publication time. Never use a mirror
    /// to obtain the checksum for a version outside the built-in table.
    pub async fn upgrade(&self, candidate: &str, age: Duration) -> io::Result<PathBuf> {
        if let Some(path) = self.env.get("MAGPIE_BUN") {
            return Ok(path.into());
        }
        let _permit = DOWNLOAD.acquire().await.map_err(io::Error::other)?;
        let current = self.ensure_locked().await?;
        let root = self.root();
        let mut state = read_state(&root);
        let old = current
            .parent()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .unwrap_or(VERSION)
            .to_owned();
        if age < Duration::from_secs(48 * 3600)
            || version(candidate) <= version(&old).max(version(VERSION))
            || state["bad"]
                .as_array()
                .is_some_and(|bad| bad.iter().any(|b| b == candidate))
        {
            return Ok(current);
        }
        let path = match cached(&root, candidate) {
            Some(path) => path,
            None => self.fetch(candidate).await?,
        };
        if self.trial(&path).await.as_deref() != Some(candidate) {
            quarantine(&mut state, candidate);
            save_state(&root, &state)?;
            prune(&root, &state);
            return Ok(current);
        }
        state["previous"] = old.into();
        state["current"] = candidate.into();
        save_state(&root, &state)?;
        prune(&root, &state);
        Ok(path)
    }
}

fn rollback_pair<'a>(
    root: &Path,
    state: &'a serde_json::Value,
    failed: &Path,
) -> Option<(&'a str, &'a str)> {
    let current = state["current"].as_str()?;
    let previous = state["previous"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(VERSION);
    (usable(state, current)
        && usable(state, previous)
        && current != previous
        && root.join(current).join(EXE) == failed)
        .then_some((current, previous))
}

fn usable(state: &serde_json::Value, v: &str) -> bool {
    version(v) >= version(VERSION)
        && !state["bad"]
            .as_array()
            .is_some_and(|list| list.iter().any(|n| n == v))
}

fn quarantine(state: &mut serde_json::Value, v: &str) {
    if !state["bad"].is_array() {
        state["bad"] = serde_json::json!([]);
    }
    state["bad"].as_array_mut().expect("array").push(v.into());
}

fn read_state(root: &Path) -> serde_json::Value {
    fs_store::read(&root.join("state.json"))
        .ok()
        .flatten()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}))
}
fn save_state(root: &Path, value: &serde_json::Value) -> io::Result<()> {
    fs_store::write_atomic(
        &root.join("state.json"),
        &serde_json::to_vec_pretty(value)?,
        Access::Private,
    )
}
fn cached(root: &Path, v: &str) -> Option<PathBuf> {
    let dir = root.join(v);
    let exe = dir.join(EXE);
    if !exe.exists() {
        let _ = fs::rename(dir.join(EXE.trim_start_matches("magpie-")), &exe);
    }
    fs::symlink_metadata(&exe)
        .ok()
        .filter(|m| m.is_file() && m.len() > 0)
        .map(|_| exe)
}
struct Temp(PathBuf);
impl Temp {
    fn create(dir: &Path) -> io::Result<(Self, AppendFile)> {
        let name = getrandom::u64().map_err(|_| io::Error::other("no random file name"))?;
        let path = dir.join(format!(".bun-{name:016x}.part"));
        if !fs_store::prepare_private(&path)? {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let tmp = Self(path);
        let file = AppendFile::open(&tmp.0)?;
        Ok((tmp, file))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

// Bun releases are ordinary single-disk ZIPs. Read the central directory for
// compressed sizes (the local header may defer them to a data descriptor).
// Never materialize an archive-supplied path, link or executable mode.
fn extract(path: &Path, dir: &Path, target: &str) -> io::Result<PathBuf> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut tail = vec![0; size.min(65557) as usize];
    file.seek(SeekFrom::Start(size - tail.len() as u64))?;
    file.read_exact(&mut tail)?;
    let pos = tail
        .windows(4)
        .rposition(|b| b == b"PK\x05\x06")
        .ok_or(io::ErrorKind::InvalidData)?;
    let end = tail.get(pos..pos + 22).ok_or(io::ErrorKind::InvalidData)?;
    file.seek(SeekFrom::Start(long(end, 16)))?;
    let exe = EXE.trim_start_matches("magpie-");
    for _ in 0..short(end, 10).min(1024) {
        let mut h = [0; 46];
        file.read_exact(&mut h)?;
        if &h[..4] != b"PK\x01\x02" {
            break;
        }
        let mut name = vec![0; short(&h, 28) as usize];
        file.read_exact(&mut name)?;
        file.seek(SeekFrom::Current((short(&h, 30) + short(&h, 32)) as i64))?;
        if name != format!("{target}/{exe}").as_bytes() && name != exe.as_bytes() {
            continue;
        }
        file.seek(SeekFrom::Start(long(&h, 42)))?;
        let mut local = [0; 30];
        file.read_exact(&mut local)?;
        if &local[..4] != b"PK\x03\x04"
            || short(&local, 8) != short(&h, 10)
            || short(&h, 8) & 1 != 0
        {
            break;
        }
        file.seek(SeekFrom::Current(
            (short(&local, 26) + short(&local, 28)) as i64,
        ))?;
        let input = file.take(long(&h, 20));
        let reader: Box<dyn Read> = match short(&h, 10) {
            0 => Box::new(input),
            8 => Box::new(flate2::read::DeflateDecoder::new(input)),
            _ => break,
        };
        return publish(reader, dir, long(&h, 24));
    }
    Err(io::Error::other("no supported Bun executable in release"))
}
fn short(b: &[u8], i: usize) -> u32 {
    u16::from_le_bytes([b[i], b[i + 1]]) as u32
}
fn long(b: &[u8], i: usize) -> u64 {
    u32::from_le_bytes(b[i..i + 4].try_into().expect("fixed header")) as u64
}
fn publish(mut input: impl Read, dir: &Path, expected: u64) -> io::Result<PathBuf> {
    if expected == 0 || expected > MAX_EXE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let (tmp, mut out) = Temp::create(dir)?;
    let mut buf = [0; 65536];
    let mut size = 0;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > expected {
            return Err(io::ErrorKind::InvalidData.into());
        }
        out.append(&buf[..n])?;
    }
    if size != expected {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp.0, fs::Permissions::from_mode(0o755))?;
    }
    out.sync()?;
    drop(out);
    let dest = dir.join(EXE);
    fs::rename(&tmp.0, &dest)?;
    Ok(dest)
}

use super::{Location, Slot, Token, Track};
use crate::{
    clock::Timestamp,
    logins::{Error, nonce},
    proc::Command as Tool,
};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, time::timeout};

const FILE_STORAGE: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";
const HOME_VARS: [&str; 4] = ["HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME"];

#[derive(Clone)]
pub struct Cli {
    program: PathBuf,
    mode: Launch,
}

#[derive(Clone)]
enum Launch {
    Local,
    /// An already-resolved distribution and absolute executable path. The
    /// caller owns availability discovery and guest process supervision.
    Wsl {
        distro: String,
        executable: String,
    },
}

impl Cli {
    pub fn local(program: PathBuf) -> Result<Self, Error> {
        if !program.is_absolute() {
            return Err(Error::Unavailable);
        }
        Ok(Self {
            program,
            mode: Launch::Local,
        })
    }

    /// Resolve paths only. Nothing is executed during discovery.
    pub fn find_local(home: &Path) -> Option<Self> {
        let path = std::env::var_os("PATH")
            .into_iter()
            .flat_map(|v| std::env::split_paths(&v).collect::<Vec<_>>());
        let fallback = if cfg!(windows) {
            std::env::var_os("LOCALAPPDATA")
                .map(|p| PathBuf::from(p).join("agy/bin"))
                .into_iter()
                .collect()
        } else {
            vec![home.join(".local/bin"), "/usr/local/bin".into()]
        };
        let name = if cfg!(windows) { "agy.exe" } else { "agy" };
        path.chain(fallback)
            .filter(|p| p.is_absolute())
            .map(|p| p.join(name))
            .find(|p| p.is_file())
            .and_then(|p| Self::local(p).ok())
    }

    /// A mapping for a supervised WSL host. Opt into this only when the
    /// caller can terminate and drain a guest process tree.
    pub fn wsl(program: PathBuf, distro: String, executable: String) -> Result<Self, Error> {
        if !program.is_absolute()
            || distro.is_empty()
            || distro.starts_with('-')
            || distro.chars().any(char::is_control)
            || !executable.starts_with('/')
            || executable.chars().any(char::is_control)
        {
            return Err(Error::Unavailable);
        }
        Ok(Self {
            program,
            mode: Launch::Wsl { distro, executable },
        })
    }

    pub fn shares_loopback(&self) -> bool {
        matches!(self.mode, Launch::Local)
    }

    pub fn home(&self, root: &Path) -> Result<Home, Error> {
        let directory = root.join(format!(".agy-{}", nonce()?));
        let builder = &mut std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(builder, 0o700);
        builder.create(&directory).map_err(|_| Error::Storage)?;
        let home = Home {
            directory,
            cli: self.clone(),
        };
        for path in [
            ".config",
            ".cache",
            ".local/share",
            "AppData/Roaming",
            "AppData/Local",
            "tmp",
        ] {
            std::fs::create_dir_all(home.directory.join(path)).map_err(|_| Error::Storage)?;
        }
        Ok(home)
    }
}

pub struct Home {
    directory: PathBuf,
    cli: Cli,
}

impl Home {
    fn command(&self, args: &[&str]) -> Tool {
        let home = self.directory.as_path();
        let command = Tool::new(&self.cli.program).current_dir(home).env_clear();
        let command = pass_host_environment(command)
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env(FILE_STORAGE, "1");
        match &self.cli.mode {
            Launch::Local => local_home(command, home).args(args),
            Launch::Wsl { distro, executable } => command
                .env("WSLENV", wsl_environment())
                .args(["--distribution", distro, "--exec", executable])
                .args(args),
        }
    }

    pub async fn check_version(&self) -> Result<(), Error> {
        #[cfg(windows)]
        if matches!(self.cli.mode, Launch::Local) && opens_window(&self.cli.program).await {
            return Err(Error::Unavailable);
        }
        let mut child = self
            .command(&["--version"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Error::Unavailable)?;
        let stdout = child.stdout.take().ok_or(Error::Unavailable)?;
        let mut bytes = Vec::new();
        let status = timeout(Duration::from_secs(5), async {
            stdout.take(4097).read_to_end(&mut bytes).await?;
            child.wait().await
        })
        .await;
        let status = match status {
            Ok(Ok(status)) => status,
            Ok(Err(_)) => {
                child.kill().await.map_err(|_| Error::Unavailable)?;
                return Err(Error::Unavailable);
            }
            Err(_) => {
                child.kill().await.map_err(|_| Error::Unavailable)?;
                return Err(Error::Timeout);
            }
        };
        if !status.success() || bytes.len() > 4096 {
            return Err(Error::Unavailable);
        }
        let version = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| text.split_ascii_whitespace().find_map(version_triplet))
            .ok_or(Error::Unavailable)?;
        if version <= [1, 5, 29] {
            return Err(Error::AntigravityUpgrade);
        }
        Ok(())
    }

    pub fn login(&self) -> Tool {
        self.command(&["login", "--no-browser"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
    }

    pub async fn unified(&self) -> Result<Token, Error> {
        self.read_token(Track::Unified).await
    }

    async fn read_token(&self, track: Track) -> Result<Token, Error> {
        let slots = Location::files(&self.directory);
        let raw = slots.read(track.into()).await?.ok_or(Error::Missing)?;
        let token = Token::parse(&raw)?;
        if token.track() != track {
            return Err(Error::Refused);
        }
        Ok(token)
    }

    pub async fn renew(
        &self,
        token: &Token,
        apply: impl FnOnce(Tool) -> Tool,
        now: impl FnOnce() -> Timestamp,
    ) -> Result<Token, Error> {
        self.usage(token.track().into(), &token.force_refresh()?, apply)
            .await?;
        let fresh = self.read_token(token.track()).await?;
        if !fresh.user().eq_ignore_ascii_case(token.user()) || !fresh.live_at(now()) {
            return Err(Error::Refused);
        }
        Ok(fresh)
    }

    pub async fn report(
        &self,
        token: &Token,
        apply: impl FnOnce(Tool) -> Tool,
    ) -> Result<Vec<u8>, Error> {
        if token.track() != Track::Unified {
            return Err(Error::Unavailable);
        }
        let output = self.usage(Slot::Unified, token.raw(), apply).await?;
        let fresh = self.unified().await?;
        if !fresh.same_login(token)
            || fresh.auth().access_token != token.auth().access_token
            || fresh.auth().expiry_ms != token.auth().expiry_ms
        {
            return Err(Error::Conflict);
        }
        Ok(output)
    }

    async fn usage(
        &self,
        slot: Slot,
        raw: &str,
        apply: impl FnOnce(Tool) -> Tool,
    ) -> Result<Vec<u8>, Error> {
        let slots = Location::files(&self.directory);
        let seed = slots.encode(raw);
        let previous = slots.read_entry(slot).await?;
        slots
            .change_entry(slot, previous.as_ref(), Some(&seed))
            .await?;
        slots.select(slot == Slot::Unified)?;
        usage(apply(self.command(&["usage", "--json"]))).await
    }

    pub fn close(mut self) -> Result<(), Error> {
        std::fs::remove_dir_all(&self.directory).map_err(|_| Error::Storage)?;
        self.directory.clear();
        Ok(())
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        if !self.directory.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }
}

async fn usage(command: Tool) -> Result<Vec<u8>, Error> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| Error::Unavailable)?;
    let mut stdout = child.stdout.take().ok_or(Error::Unavailable)?;
    let mut stderr = child.stderr.take().ok_or(Error::Unavailable)?;
    let result = timeout(Duration::from_secs(25), async {
        tokio::try_join!(
            child.wait(),
            capture(&mut stdout, 1 << 20),
            capture(&mut stderr, 16_384)
        )
    })
    .await;
    match result {
        Ok(Ok((status, output, _))) if status.success() => Ok(output),
        Ok(Ok((_, output, stderr))) if diagnostic(&output) || diagnostic(&stderr) => {
            Err(Error::Refused)
        }
        Ok(Ok(_)) => Err(Error::Unavailable),
        Ok(Err(_)) => {
            child.kill().await.map_err(|_| Error::Unavailable)?;
            Err(Error::Unavailable)
        }
        Err(_) => {
            child.kill().await.map_err(|_| Error::Unavailable)?;
            Err(Error::Timeout)
        }
    }
}

// CREATE_NO_WINDOW hides a console, but a GUI executable can still open its own window.
// As in guiPE, only skip a recognized GUI subsystem in the first 4 KiB.
#[cfg(windows)]
async fn opens_window(program: &Path) -> bool {
    let Ok(file) = tokio::fs::File::open(program).await else {
        return false;
    };
    let mut bytes = Vec::with_capacity(4096);
    if file.take(4096).read_to_end(&mut bytes).await.is_err()
        || bytes.len() < 64
        || !bytes.starts_with(b"MZ")
    {
        return false;
    }
    let offset = u32::from_le_bytes(bytes[60..64].try_into().unwrap()) as usize;
    let Some(pe) = bytes.get(offset..) else {
        return false;
    };
    // The optional header starts after the signature and the 20-byte COFF header.
    let Some(optional) = pe.get(24..) else {
        return false;
    };
    offset >= 64
        && pe.starts_with(b"PE\0\0")
        && optional.len() >= 70
        && matches!(
            u16::from_le_bytes([optional[0], optional[1]]),
            0x10b | 0x20b
        )
        && u16::from_le_bytes([optional[68], optional[69]]) == 2
}

#[cfg(windows)]
#[cfg(test)]
#[path = "../../../../../tests/unit-rust/src/private/agy_version.rs"]
mod version_tests;

fn version_triplet(word: &str) -> Option<[u32; 3]> {
    let value = word.strip_prefix('v').unwrap_or(word);
    let numbers = value.split(['-', '+']).next()?;
    let mut fields = numbers.split('.');
    let [major, minor, patch] =
        [(); 3].map(|()| fields.next().and_then(|field| field.parse().ok()));
    if fields.next().is_some() {
        return None;
    }
    Some([major?, minor?, patch?])
}

async fn capture(
    reader: &mut (impl AsyncReadExt + Unpin),
    limit: u64,
) -> Result<Vec<u8>, std::io::Error> {
    let mut bytes = Vec::new();
    reader.take(limit).read_to_end(&mut bytes).await?;
    tokio::io::copy(reader, &mut tokio::io::sink()).await?;
    Ok(bytes)
}

fn diagnostic(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(16_384)]).to_ascii_lowercase();
    text.contains("invalid_grant") || text.contains("expired or revoked")
}

pub fn wsl_environment() -> String {
    let mut keys = HOME_VARS.map(|k| format!("{k}/p")).to_vec();
    keys.extend(
        [
            FILE_STORAGE,
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "http_proxy",
            "https_proxy",
            "NO_PROXY",
        ]
        .map(str::to_owned),
    );
    keys.join(":")
}

fn pass_host_environment(mut command: Tool) -> Tool {
    const ALLOW: &[&str] = &[
        "PATH",
        "SystemRoot",
        "WINDIR",
        "ComSpec",
        "PATHEXT",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TERM",
        "TZ",
    ];
    for key in ALLOW {
        if let Some(value) = std::env::var_os(key) {
            command = command.env(key, value);
        }
    }
    command
}

fn local_home(command: Tool, home: &Path) -> Tool {
    let command = command
        .env("USERPROFILE", home)
        .env("TMPDIR", home.join("tmp"))
        .env("TMP", home.join("tmp"))
        .env("TEMP", home.join("tmp"));
    if !cfg!(windows) {
        return command;
    }
    let mut parts = home.components();
    let drive = parts
        .next()
        .map_or_else(|| OsStr::new(""), |p| p.as_os_str());
    command
        .env("HOMEDRIVE", drive)
        .env("HOMEPATH", parts.as_path())
        .env("APPDATA", home.join("AppData/Roaming"))
        .env("LOCALAPPDATA", home.join("AppData/Local"))
}

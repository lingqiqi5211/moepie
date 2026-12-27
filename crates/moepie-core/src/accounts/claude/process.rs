use super::{
    Location, Run, Security, browser, identity, location,
    usage::{self, UsageError},
};
use crate::{
    logins::{Connection, Error, nonce},
    proc::Command as Tool,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

pub(super) fn clean(mut command: Tool) -> Tool {
    for key in [
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BETAS",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDECODE",
        "CLAUDE_CONFIG_DIR",
        "CLAUDE_SECURESTORAGE_CONFIG_DIR",
        "CLAUDE_CODE_SSE_PORT",
        "CLAUDE_CODE_EXTRA_BODY",
        "BROWSER",
        browser::HANDOFF,
    ] {
        command = command.env_remove(key);
    }
    command
}

struct Temp(PathBuf);
impl Temp {
    fn new(root: &Path, prefix: &str) -> Result<Self, Error> {
        let parent = root.join("claude-accounts");
        location::create(&parent)?;
        let dir = parent.join(format!("{prefix}-{}", nonce()?));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&dir).map_err(|_| Error::Storage)?;
        Ok(Self(dir))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
pub struct Cli {
    pub root: PathBuf,
    pub executable: PathBuf,
    pub opener: PathBuf,
    pub security: Option<Security>,
    pub loopback: bool,
}

pub struct SignIn {
    location: Location,
    opener: PathBuf,
    executable: PathBuf,
    _temp: Temp,
}

impl Cli {
    pub fn sign_in(&self) -> Result<SignIn, Error> {
        let dir = Temp::new(&self.root, "signin")?;
        browser::prepare(&dir.0)?;
        Ok(SignIn {
            location: Location::isolated(&dir.0, self.security.clone())?,
            opener: self.opener.clone(),
            executable: self.executable.clone(),
            _temp: dir,
        })
    }

    pub async fn usage(
        &self,
        run: &Run,
        apply: impl FnOnce(Tool) -> Tool,
    ) -> Result<String, UsageError> {
        if run.setup.is_some() {
            return Err(UsageError::Invalid);
        }
        let temp = Temp::new(&self.root, "usage").map_err(|_| UsageError::Invalid)?;
        let cmd = Tool::new(&self.executable)
            .args([
                "-p",
                "/usage",
                "--output-format",
                "json",
                "--tools",
                "",
                "--strict-mcp-config",
                "--setting-sources",
                "",
                "--no-session-persistence",
            ])
            .current_dir(&temp.0)
            .stdin(Stdio::null())
            .env("ENABLE_CLAUDEAI_MCP_SERVERS", "0")
            .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
            .env("DISABLE_TELEMETRY", "1")
            .env("DISABLE_ERROR_REPORTING", "1")
            .env("DISABLE_AUTOUPDATER", "1");
        let output = apply(run.apply(cmd))
            .output(Duration::from_secs(45))
            .await
            .map_err(|_| UsageError::Invalid)?;
        if !output.status.success()
            && !matches!(usage::result(&output.stdout), Err(UsageError::Denied))
        {
            return Err(UsageError::Invalid);
        }
        usage::result(&output.stdout)
    }
}

impl SignIn {
    fn command(&self) -> Tool {
        clean(Tool::new(&self.executable))
            .current_dir(&self.location.dir)
            .env("CLAUDE_CONFIG_DIR", &self.location.dir)
    }
    pub fn start(&self) -> Tool {
        self.command()
            .args(["auth", "login", "--claudeai"])
            .env("BROWSER", &self.opener)
            .env(browser::HANDOFF, self.location.dir.join(".opened-url"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
    }
    pub fn opened(&self) -> Result<Option<browser::Link>, Error> {
        browser::opened(&self.location.dir)
    }
    pub async fn finish(&self, apply: impl FnOnce(Tool) -> Tool) -> Result<Connection, Error> {
        let output = apply(
            self.command()
                .args(["auth", "status", "--json"])
                .stdin(Stdio::null()),
        )
        .output(Duration::from_secs(15))
        .await
        .map_err(|_| Error::Unavailable)?;
        let status = serde_json::from_slice(&output.stdout).unwrap_or_default();
        let data = self.location.signed_in(&status).await?;
        identity::connection(&data)
    }
    pub async fn clear(&self) -> Result<(), Error> {
        Ok(self.location.clear().await?)
    }
}

//! Older Bun versions can fetch objects without moving their bare clone's
//! local refs (#2954). Only intervene after verifying a stale installation.
use super::{Store, bun::directory};
use std::{fs, io, path::Path, time::Duration};

impl Store {
    pub(super) async fn refresh_git_cache(&self, spec: &str) -> io::Result<bool> {
        let Some(remote) = self.remote_url(spec) else {
            return Ok(false);
        };
        let Ok(url) = url::Url::parse(&remote) else {
            return Ok(false);
        };
        let ssh_user = url.scheme() == "ssh"
            && url
                .username()
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            && !url.username().starts_with('-');
        if (!url.username().is_empty() && !ssh_user)
            || url.password().is_some()
            || url.query().is_some()
        {
            return Ok(false);
        }
        let bun = self.runtime.env.cache.join("bun");
        let root = bun.join("install-cache");
        if !directory(&self.runtime.env.cache) || !directory(&bun) || !directory(&root) {
            return Ok(false);
        }
        for entry in fs::read_dir(root)?.take(4096).flatten() {
            let dir = entry.path();
            if dir.extension().is_none_or(|ext| ext != "git")
                || !directory(&dir)
                || !directory(&dir.join("refs"))
                || !directory(&dir.join("objects"))
                || origin(&dir).as_deref() != Some(remote.as_str())
            {
                continue;
            }
            // Supply the requested address explicitly. Never fetch a URL read
            // from the cache, which can contain old credentials.
            let result = self
                .runtime
                .env
                .command(Path::new("git"), &self.dir)
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
                .arg("--git-dir")
                .arg(&dir)
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "fetch",
                    "--quiet",
                    "--no-recurse-submodules",
                    "--",
                    &remote,
                    "+refs/heads/*:refs/heads/*",
                    "+refs/tags/*:refs/tags/*",
                ])
                .output(Duration::from_secs(60))
                .await?;
            if !result.status.success() {
                return Err(io::Error::other("failed to refresh Git plugin cache"));
            }
            return Ok(true);
        }
        Ok(false)
    }
}

// Recognize the simple bare-clone config Git writes for Bun. Skip ambiguous
// origins and config includes. Paths on case-sensitive hosts must match exactly.
pub(super) fn origin(dir: &Path) -> Option<String> {
    let file = dir.join("config");
    if !file
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= 65536)
    {
        return None;
    }
    let config = fs::read_to_string(file).ok()?;
    let mut section = "";
    let mut bare = false;
    let mut matched = None;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            if !matches!(line, "[core]" | "[remote \"origin\"]") {
                return None;
            }
            section = line;
        } else if let Some((key, value)) = line.split_once('=') {
            let value = value.trim();
            match (section, key.trim()) {
                ("[core]", "bare") => bare = value == "true",
                ("[remote \"origin\"]", "url") => {
                    if matched.is_some() {
                        return None;
                    }
                    let url = value
                        .strip_prefix('"')
                        .and_then(|v| v.strip_suffix('"'))
                        .unwrap_or(value);
                    matched = Some(url.strip_prefix("git+").unwrap_or(url).to_owned());
                }
                (
                    "[core]",
                    "repositoryformatversion"
                    | "filemode"
                    | "ignorecase"
                    | "precomposeunicode"
                    | "symlinks",
                ) => {}
                ("[remote \"origin\"]", "fetch") => {}
                _ => return None,
            }
        } else if !line.is_empty() && !line.starts_with(['#', ';']) {
            return None;
        }
    }
    matched.filter(|_| bare)
}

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
        if !url.username().is_empty() || url.password().is_some() || url.query().is_some() {
            return Ok(false);
        }
        let bun = self.runtime.env.cache.join("bun");
        let root = bun.join("install-cache");
        if !directory(&bun) || !directory(&root) {
            return Ok(false);
        }
        for entry in fs::read_dir(root)?.take(4096).flatten() {
            let dir = entry.path();
            if dir.extension().is_none_or(|ext| ext != "git")
                || !directory(&dir)
                || !directory(&dir.join("refs"))
                || !directory(&dir.join("objects"))
                || !matches_origin(&dir, &remote)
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
fn matches_origin(dir: &Path, remote: &str) -> bool {
    let file = dir.join("config");
    if !file
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= 65536)
    {
        return false;
    }
    let Ok(config) = fs::read_to_string(file) else {
        return false;
    };
    let mut section = "";
    let mut bare = false;
    let mut matched = false;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            if !matches!(line, "[core]" | "[remote \"origin\"]") {
                return false;
            }
            section = line;
        } else if let Some((key, value)) = line.split_once('=') {
            let value = value.trim();
            match (section, key.trim()) {
                ("[core]", "bare") => bare = value == "true",
                ("[remote \"origin\"]", "url") => {
                    if matched || value.trim_matches('"').trim_start_matches("git+") != remote {
                        return false;
                    }
                    matched = true;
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
                _ => return false,
            }
        }
    }
    bare && matched
}

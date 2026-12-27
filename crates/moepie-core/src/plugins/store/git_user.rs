//! Older Bun manifests, lock entries and bare origins can retain HTTP userinfo.
//! Only edit the installation owned by this Store, never a linked file or Git config.
use super::*;
use crate::fs_store::Access;
use std::{collections::BTreeSet, fs};

fn repo(spec: &str) -> Option<&str> {
    let url = spec.strip_prefix("git+").unwrap_or(spec);
    let repo = url.split('#').next()?;
    (repo.starts_with("http://") || repo.starts_with("https://")).then_some(repo)
}

fn without_user(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    if parsed.username().is_empty() && parsed.password().is_none() {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let (_, host) = authority.rsplit_once('@')?;
    Some(format!("{scheme}://{host}{}", &rest[authority.len()..]))
}

impl Store {
    pub(super) fn check_bun_files(&self) -> io::Result<()> {
        for dir in [&self.runtime.env.root, &self.dir] {
            if dir.symlink_metadata().is_ok() && !bun::directory(dir) {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        for name in ["package.json", "package.json.broken", "bun.lock"] {
            match self.dir.join(name).symlink_metadata() {
                Ok(m) if m.is_file() => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        Ok(())
    }

    pub(super) fn strip_git_users(&self, doc: &Config, data: &[u8]) -> io::Result<()> {
        let Some(deps) = doc.get("dependencies").and_then(Value::as_object) else {
            return Ok(());
        };
        let mut repos = BTreeSet::new();
        let mut edits = vec![];
        for value in deps.values().filter_map(Value::as_str) {
            let Some(old) = repo(value) else { continue };
            if let Some(clean) = without_user(old) {
                edits.push((value, value.replacen(old, &clean, 1)));
                repos.insert(clean);
            } else {
                repos.insert(old.to_owned());
            }
        }
        if repos.is_empty() {
            return Ok(());
        }
        // A failed lock write must leave the original manifest available for retry.
        let lock = self.dir.join("bun.lock");
        if let Some(bytes) = fs_store::read(&lock)? {
            let text = std::str::from_utf8(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
            static URL: LazyLock<regex::Regex> =
                LazyLock::new(|| regex::Regex::new(r#"https?://[^" \r\n\t#]+"#).expect("lock URL"));
            let replaced = URL.replace_all(text, |m: &regex::Captures<'_>| {
                without_user(&m[0])
                    .filter(|u| repos.contains(u))
                    .unwrap_or_else(|| m[0].to_owned())
            });
            if replaced != text {
                fs_store::write_atomic(&lock, replaced.as_bytes(), Access::Private)?;
            }
        }
        let cache = self.runtime.env.cache.join("bun");
        let root = cache.join("install-cache");
        if bun::directory(&self.runtime.env.cache)
            && bun::directory(&cache)
            && bun::directory(&root)
        {
            for item in fs::read_dir(&root)?.take(4096) {
                let dir = item?.path();
                if dir.extension().is_some_and(|s| s == "git")
                    && bun::directory(&dir)
                    && bun::directory(&dir.join("objects"))
                    && bun::directory(&dir.join("refs"))
                    && let Some(origin) = git_cache::origin(&dir)
                    && let Some(url) = repo(&origin)
                    && let Some(clean) = without_user(url)
                    && repos.contains(&clean)
                {
                    fs::remove_dir_all(dir)?;
                }
            }
        }
        if edits.is_empty() {
            return Ok(());
        }
        let mut text = std::str::from_utf8(data)
            .map_err(|_| io::ErrorKind::InvalidData)?
            .to_owned();
        edits.sort_by_key(|(s, _)| std::cmp::Reverse(s.len()));
        for (old, clean) in edits {
            text = text.replace(
                &Value::from(old).to_string(),
                &Value::from(clean).to_string(),
            );
        }
        let checked: Value = serde_json::from_str(&text).map_err(|_| io::ErrorKind::InvalidData)?;
        if checked["dependencies"].as_object().is_none_or(|d| {
            d.values()
                .filter_map(Value::as_str)
                .filter_map(repo)
                .any(|s| without_user(s).is_some())
        }) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        fs_store::write_atomic(
            &self.dir.join("package.json"),
            text.as_bytes(),
            Access::Private,
        )
    }
}

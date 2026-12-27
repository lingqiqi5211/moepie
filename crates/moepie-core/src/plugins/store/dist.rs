//! Bun can keep an older tarball in packages even after workspaces and the
//! manifest have moved on (#3622). Never discard a file Bun might still need.
use super::*;
use std::{collections::BTreeSet, fs};

pub(super) fn archive(file: &str) -> bool {
    file.ends_with(".tgz")
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn dist_path(value: &str) -> Option<&str> {
    let value = value.strip_prefix("file:").unwrap_or(value);
    let file = value
        .strip_prefix("./")
        .unwrap_or(value)
        .strip_prefix("dist/")?;
    archive(file).then_some(file)
}
fn regular(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
}
fn named(manifest: &str, file: &str) -> bool {
    // Older Bun wrote duplicate keys. Keep all their tarballs.
    manifest.contains(&format!("dist/{file}\""))
}
fn locked(text: &str) -> impl Iterator<Item = (&str, &str)> {
    static LOCKED: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
        r#"\[[ \r\n\t]*"((?:@[a-z0-9._~-]+/)?[a-z0-9._~-]+)@(?:file:)?(?:\./)?dist/([A-Za-z0-9._-]+\.tgz)""#
    ).expect("locked dist package")
    });
    LOCKED.captures_iter(text).map(|c| {
        let (_, fields) = c.extract::<2>();
        (fields[0], fields[1])
    })
}
impl Store {
    fn dist_files(&self) -> Option<(String, String)> {
        if !bun::directory(&self.dir.join("dist")) {
            return None;
        }
        let manifest = fs::read_to_string(self.dir.join("package.json")).ok()?;
        let lock = fs_store::read(&self.dir.join("bun.lock"))
            .ok()?
            .unwrap_or_default();
        Some((manifest, String::from_utf8(lock).ok()?))
    }
    pub(super) fn stale_dist(&self) -> BTreeSet<String> {
        let mut stale = BTreeSet::new();
        let Some((manifest, lock)) = self.dist_files() else {
            return stale;
        };
        let Ok(doc) = serde_json::from_str::<Value>(&manifest) else {
            return stale;
        };
        for (name, old) in locked(&lock) {
            if valid_name(name)
                && !named(&manifest, old)
                && let Some(new) = doc["dependencies"][name].as_str().and_then(dist_path)
                && old != new
                && regular(&self.dir.join("dist").join(new))
            {
                stale.insert(name.to_owned());
            }
        }
        stale
    }
    pub(super) fn prune_dist(&self) {
        let Some((manifest, lock)) = self.dist_files() else {
            return;
        };
        let keep: BTreeSet<_> = locked(&lock).map(|(_, file)| file).collect();
        let Ok(items) = fs::read_dir(self.dir.join("dist")) else {
            return;
        };
        for item in items.take(4096).flatten() {
            let file = item.file_name();
            if let Some(file) = file.to_str()
                && archive(file)
                && !keep.contains(file)
                && !named(&manifest, file)
                && regular(&item.path())
            {
                let _ = fs::remove_file(item.path());
            }
        }
    }
}

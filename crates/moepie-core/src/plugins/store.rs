//! 0.1.x keeps plugin configuration separate from credentials and installed files.
use super::{
    bun::Runtime,
    environment::{heavy_bound, memory_limit},
    *,
};
use crate::{
    clock::SystemClock,
    fs_store::{self, StateFile},
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};

#[derive(Default, Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Entry {
    pub spec: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Config>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub auto_update: String,
    #[serde(flatten)]
    pub extra: Config,
}
// Go encodes nil slices and maps in existing state as null.
fn nullable<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[derive(Default, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct List {
    #[serde(deserialize_with = "nullable")]
    pub plugins: Vec<Entry>,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "Config::is_empty"
    )]
    pub config: Config,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub prefer: BTreeMap<String, String>,
    #[serde(flatten)]
    pub extra: Config,
}

pub fn local(spec: &str) -> bool {
    spec.starts_with(['.', '/', '\\'])
        || spec.starts_with("file://")
        || spec.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && spec.as_bytes().get(1) == Some(&b':')
            && matches!(spec.as_bytes().get(2), Some(b'/' | b'\\'))
}
pub fn git(spec: &str) -> bool {
    static GIT: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
        regex_lite::Regex::new(r"^(?:(?:github|gitlab|bitbucket):|git\+[a-z]+://|git://)\S+$|^https?://(?:www\.)?(?:github\.com|gitlab\.com|bitbucket\.org)/\S+$|^[A-Za-z0-9][A-Za-z0-9_.-]*/[A-Za-z0-9_.-]+(?:#\S+)?$").expect("git spec")
    });
    !local(spec) && GIT.is_match(spec)
}
pub fn clean_spec(s: &str) -> io::Result<String> {
    let spec = s.trim();
    if spec.is_empty() || spec.starts_with('-') || spec.contains(char::is_control) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if !local(spec) && spec.contains("://") {
        let mut u = url::Url::parse(spec).map_err(|_| io::ErrorKind::InvalidInput)?;
        if u.password().is_some() || u.query().is_some() {
            return Err(io::Error::other(
                "remove credentials from the repository address",
            ));
        }
        if u.scheme().ends_with("http") || u.scheme().ends_with("https") {
            let _ = u.set_username("");
        }
        return Ok(u.into());
    }
    Ok(spec.into())
}
fn saved_spec(spec: &str) -> io::Result<String> {
    if !local(spec) && spec.contains("://") {
        let mut url = url::Url::parse(spec).map_err(|_| io::ErrorKind::InvalidInput)?;
        if url.password().is_some() {
            let _ = url.set_password(None);
            let _ = url.set_username("");
        }
        return clean_spec(url.as_str());
    }
    clean_spec(spec)
}

fn sanitize(list: &mut List) -> io::Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for entry in &mut list.plugins {
        entry.spec = saved_spec(&entry.spec)?;
    }
    list.plugins.retain(|entry| seen.insert(entry.spec.clone()));
    for spec in list.prefer.values_mut() {
        *spec = saved_spec(spec)?;
    }
    Ok(())
}

pub fn package(spec: &str) -> &str {
    if local(spec) || git(spec) {
        return spec;
    }
    spec.rsplit_once('@')
        .filter(|(n, _)| !n.is_empty())
        .map_or(spec, |(n, _)| n)
}
impl Entry {
    pub fn pinned(&self) -> bool {
        !matches!(&self.spec[package(&self.spec).len()..], "" | "@latest")
    }
    pub fn automatic(&self) -> bool {
        !self.off
            && !local(&self.spec)
            && !self.pinned()
            && match self.auto_update.as_str() {
                "on" => true,
                "off" => false,
                _ => self.spec.starts_with("@magpie-community/"),
            }
    }
}

mod install;
mod registry;
mod updates;
pub use registry::{Listing, Registry, resolve};
pub use updates::{Updated, Updates, Waiting};

pub struct Store {
    pub registry: Option<String>,
    pub runtime: Runtime,
    list: StateFile<List>,
    dir: PathBuf,
}
impl Store {
    pub fn new(runtime: Runtime) -> Self {
        let root = &runtime.env.root;
        Self {
            registry: None,
            list: StateFile::new(root.join("plugins.json"), Arc::new(SystemClock)),
            dir: root.join("plugins"),
            runtime,
        }
    }
    pub fn read(&self) -> io::Result<List> {
        let mut list = self
            .list
            .read()
            .map_err(io::Error::other)?
            .map(|x| (*x.value).clone())
            .unwrap_or_default();
        sanitize(&mut list)?;
        Ok(list)
    }
    pub fn change<R>(&self, edit: impl FnOnce(&mut List) -> R) -> io::Result<R> {
        self.list
            .update(|current| {
                let mut list = current.clone();
                sanitize(&mut list)?;
                let result = edit(&mut list);
                sanitize(&mut list)?;
                *current = list;
                Ok(result)
            })
            .map_err(io::Error::other)?
    }
    pub fn name(&self, spec: &str) -> String {
        if git(spec)
            && let Some(manifest) = json(&self.dir.join("package.json"))
            && let Some(deps) = manifest["dependencies"].as_object()
        {
            for (name, value) in deps {
                if value.as_str().and_then(|s| saved_spec(s).ok()).as_deref() == Some(spec) {
                    return name.clone();
                }
            }
        }
        package(spec).into()
    }
    pub fn target(&self, spec: &str) -> io::Result<PathBuf> {
        if local(spec) {
            return std::path::absolute(spec.strip_prefix("file://").unwrap_or(spec));
        }
        let name = self.name(spec);
        if !valid_name(&name) {
            return Err(io::Error::other("invalid or missing plugin dependency"));
        }
        Ok(self.dir.join("node_modules").join(name))
    }
    pub fn init(&self, directory: &Path, provider_options: ProviderOptions) -> io::Result<Init> {
        let list = self.read()?;
        let mut plugins = vec![];
        for entry in list.plugins.into_iter().filter(|e| !e.off) {
            let target = self
                .target(&entry.spec)
                .unwrap_or_else(|_| self.dir.join(".missing-plugin"));
            plugins.push(Plugin {
                spec: entry.spec,
                target: target.to_string_lossy().into_owned(),
                options: entry.options,
            });
        }
        let limit = if cfg!(target_os = "linux") {
            memory_limit(Path::new("/"))
        } else {
            None
        };
        Ok(Init {
            plugins,
            directory: directory.to_string_lossy().into_owned(),
            config: list.config,
            prefer: list.prefer,
            provider_options,
            serial: false,
            heavy_mb: heavy_bound(limit),
        })
    }
    pub async fn host(&self, init: Init, log: Logger) -> io::Result<Host> {
        let runtime = self.runtime.clone();
        let prepare = move || {
            let runtime = runtime.clone();
            let log = log.clone();
            async move {
                let exe = runtime
                    .ready()
                    .await
                    .inspect_err(|error| log(&diagnostic(&error.to_string())))?;
                tokio::task::spawn_blocking(move || runtime.env.launch(exe, log))
                    .await
                    .map_err(io::Error::other)?
            }
        };
        Ok(Host::managed(init, prepare))
    }
}
fn valid_name(name: &str) -> bool {
    static NAME: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
        regex_lite::Regex::new(r"^(@[a-z0-9][a-z0-9._~-]*/)?[a-z0-9][a-z0-9._~-]*$")
            .expect("package name")
    });
    NAME.is_match(name)
}
fn json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs_store::read(path).ok()??).ok()
}

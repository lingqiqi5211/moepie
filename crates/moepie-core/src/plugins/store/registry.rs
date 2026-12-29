use super::*;
use std::collections::BTreeSet;
use url::Url;

/// A failed listing must never silently install a same-named unscoped npm
/// package. Retired subscription aliases are available offline.
pub struct Listing {
    pub package: String,
    pub aliases: Vec<String>,
}

pub fn resolve(raw: &str, list: Option<&[Listing]>) -> io::Result<String> {
    resolve_known(raw, list.unwrap_or_default(), &[], list.is_some())
}

fn short(bare: &str) -> &str {
    let name = ["middleware-", "opencode-", "tools-", "page-", "agent-"]
        .into_iter()
        .find_map(|prefix| bare.strip_prefix(prefix).filter(|s| !s.is_empty()))
        .unwrap_or(bare);
    name.strip_suffix("-auth").unwrap_or(name)
}

pub(super) fn resolve_known(
    raw: &str,
    list: &[Listing],
    replacements: &[Listing],
    complete: bool,
) -> io::Result<String> {
    let spec = clean_spec(raw)?;
    if let Some(name) = spec.strip_prefix("npm:") {
        let name = name.trim();
        if !valid_name(package(name)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        return Ok(name.into());
    }
    if local(&spec) || git(&spec) || spec.starts_with('@') {
        return Ok(spec);
    }
    let name = package(&spec);
    let mut choices = BTreeSet::new();
    for (id, package, _) in crate::migrate::retired::PACKAGES {
        if id.eq_ignore_ascii_case(name) {
            choices.insert(package);
        }
    }
    for item in replacements {
        if valid_name(&item.package)
            && item
                .aliases
                .iter()
                .any(|a| a.eq_ignore_ascii_case(name.trim()))
        {
            choices.insert(item.package.as_str());
        }
    }
    for item in list {
        let bare = item.package.rsplit('/').next().unwrap_or_default();
        if item
            .aliases
            .iter()
            .map(String::as_str)
            .chain([bare, short(bare)])
            .any(|s| {
                [s, s.replace(' ', "").as_str(), s.replace(' ', "-").as_str()]
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case(name.trim()))
            })
        {
            choices.insert(item.package.as_str());
        }
    }
    match choices.len() {
        0 if complete && valid_name(name) => Ok(spec),
        1 => Ok(format!(
            "{}{}",
            choices.first().expect("one"),
            &spec[name.len()..]
        )),
        0 if !complete => Err(io::Error::other(
            "community list unavailable, use a full package name or npm:name",
        )),
        0 => Err(io::Error::other(
            "unknown plugin or invalid npm package name",
        )),
        _ => Err(io::Error::other(format!(
            "ambiguous community name: {}",
            choices.into_iter().collect::<Vec<_>>().join(", ")
        ))),
    }
}

pub struct Registry {
    pub base: String,
    pub mirror: bool,
    pub(super) token: Option<String>,
    // Only the selected installer override or a mirror changes Bun's default.
    pub(super) bun_default: Option<String>,
}
impl Registry {
    // Unix can supply both npm spellings. Preserve Bun's order even when a
    // higher-priority value is invalid. The CLI captures these exact names.
    fn environment(env: &crate::plugins::environment::Environment) -> Option<String> {
        [
            "BUN_CONFIG_REGISTRY",
            "NPM_CONFIG_REGISTRY",
            "npm_config_registry",
        ]
        .into_iter()
        .find_map(|key| {
            let (_, value) = env.vars.iter().rev().find(|(name, _)| name == key)?;
            Self::clean(value.to_str()?).ok()
        })
    }

    pub fn clean(address: &str) -> io::Result<String> {
        let u = Url::parse(address.trim()).map_err(|_| io::ErrorKind::InvalidInput)?;
        if !matches!(u.scheme(), "http" | "https")
            || u.host().is_none()
            || !u.username().is_empty()
            || u.password().is_some()
            || u.query().is_some()
            || u.fragment().is_some()
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(u.as_str().trim_end_matches('/').into())
    }
}

impl Store {
    pub(super) async fn package_registry(&self, package: &str) -> io::Result<Registry> {
        let store = self.clone();
        let package = package.to_owned();
        tokio::task::spawn_blocking(move || store.registry_for(&package))
            .await
            .map_err(io::Error::other)?
    }

    fn registry_files(&self) -> Vec<PathBuf> {
        let env = &self.runtime.env;
        let mut paths = vec![self.dir.join("bunfig.toml"), self.dir.join(".npmrc")];
        if let Some(root) = env
            .get("XDG_CONFIG_HOME")
            .map(Path::new)
            .filter(|p| p.is_absolute())
        {
            paths.push(root.join(".bunfig.toml"));
        }
        if let Some(home) = env
            .get("HOME")
            .or_else(|| env.get("USERPROFILE"))
            .map(Path::new)
        {
            paths.extend([home.join(".bunfig.toml"), home.join(".npmrc")]);
        }
        paths
    }

    pub fn registry_for(&self, package: &str) -> io::Result<Registry> {
        let env = &self.runtime.env;
        let saved = crate::migrate::PluginDownloads::read(&env.root)?;
        let use_mirror = self.runtime.mirror || saved.mirror;
        let configured = self
            .registry
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or(saved.registry.as_deref())
            .filter(|s| !s.trim().is_empty())
            .map(Registry::clean)
            .transpose()?
            .or_else(|| Registry::environment(env));
        // Restore only the selected URL to Bun, leaving scoped lookups intact.
        let mut base = configured.clone();
        let mut scoped = None;
        let mut tokens = vec![];
        for path in self.registry_files() {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if path.extension().is_some_and(|s| s == "toml") {
                base = base.or_else(|| {
                    let doc = toml::from_str::<toml::Value>(&text).ok()?;
                    let field = doc.get("install")?.get("registry")?;
                    Registry::clean(field.as_str().or_else(|| field.get("url")?.as_str())?).ok()
                });
                continue;
            }
            for line in text.lines() {
                let Some((key, value)) = line.split_once('=') else {
                    continue;
                };
                let key = key.trim();
                let value = value.trim().trim_matches(['\'', '"']);
                let value = if let Some(var) =
                    value.strip_prefix("${").and_then(|s| s.strip_suffix('}'))
                {
                    if crate::plugins::environment::Environment::download_variable(var.as_ref()) {
                        continue;
                    }
                    env.get(var).and_then(|s| s.to_str()).unwrap_or_default()
                } else {
                    value
                };
                if key == "registry" {
                    base = base.or_else(|| Registry::clean(value).ok());
                } else if key.starts_with('@')
                    && key.strip_suffix(":registry")
                        == package.split_once('/').map(|(scope, _)| scope)
                    && key.ends_with(":registry")
                {
                    scoped = scoped.or_else(|| Registry::clean(value).ok());
                } else if let Some(key) = key.strip_suffix(":_authToken")
                    && key.starts_with("//")
                    && !value.is_empty()
                {
                    tokens.push((format!("{}/", key.trim_end_matches('/')), value.to_owned()));
                }
            }
        }
        let bun_default = configured.or_else(|| {
            (base.is_none() && use_mirror).then(|| self.runtime.sources.npm_mirror.clone())
        });
        let base = scoped.or(base);
        let mirror = base.is_none() && use_mirror;
        let base = base.unwrap_or_else(|| {
            if mirror {
                self.runtime.sources.npm_mirror.clone()
            } else {
                self.runtime.sources.npm.clone()
            }
        });
        let dart = format!("{}/", base.split_once(':').map_or("", |(_, s)| s));
        let token = tokens
            .into_iter()
            .rev()
            .filter(|(prefix, _)| dart.starts_with(prefix))
            .max_by_key(|(key, _)| key.len())
            .map(|(_, value)| value);
        Ok(Registry {
            base,
            mirror,
            token,
            bun_default,
        })
    }
}

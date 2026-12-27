use super::*;
use std::collections::BTreeSet;
use url::Url;

/// E2 supplies the marketplace entries and subscription aliases. A failed
/// listing must never silently install a same-named unscoped npm package.
pub struct Listing {
    pub package: String,
    pub aliases: Vec<String>,
}

pub fn resolve(raw: &str, list: Option<&[Listing]>) -> io::Result<String> {
    let spec = clean_spec(raw)?;
    if let Some(name) = spec.strip_prefix("npm:") {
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
    for item in list.unwrap_or_default() {
        let bare = item.package.rsplit('/').next().unwrap_or_default();
        let short = ["middleware-", "opencode-", "pi-", "magpie-"]
            .iter()
            .find_map(|p| bare.strip_prefix(p))
            .unwrap_or(bare);
        if item
            .aliases
            .iter()
            .map(String::as_str)
            .chain([bare, short])
            .any(|s| {
                [s, s.replace(' ', "").as_str(), s.replace(' ', "-").as_str()]
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case(name))
            })
        {
            choices.insert(&item.package);
        }
    }
    match choices.len() {
        0 if list.is_some() && valid_name(name) => Ok(spec),
        1 => Ok(format!(
            "{}{}",
            choices.first().expect("one"),
            &spec[name.len()..]
        )),
        _ => Err(io::Error::other(
            "use a full community package name or npm:name",
        )),
    }
}

pub struct Registry {
    pub base: String,
    pub mirror: bool,
    pub(super) token: Option<String>,
    // Only an explicit application override or a mirror changes Bun's default.
    pub(super) bun_default: Option<String>,
}
impl Registry {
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
    pub fn registry_for(&self, package: &str) -> io::Result<Registry> {
        let env = &self.runtime.env;
        let mut base = self
            .registry
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(Registry::clean)
            .transpose()?;
        let configured = base.clone();
        for key in ["BUN_CONFIG_REGISTRY", "NPM_CONFIG_REGISTRY"] {
            base = base.or_else(|| Registry::clean(env.get(key)?.to_str()?).ok());
        }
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
        let mut scoped = None;
        let mut tokens = vec![];
        for path in paths {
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
                let value =
                    if let Some(var) = value.strip_prefix("${").and_then(|s| s.strip_suffix('}')) {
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
            (base.is_none() && self.runtime.mirror).then(|| self.runtime.sources.npm_mirror.clone())
        });
        let base = scoped.or(base);
        let mirror = base.is_none() && self.runtime.mirror;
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

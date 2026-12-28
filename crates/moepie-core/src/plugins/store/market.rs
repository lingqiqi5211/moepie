//! A marketplace list names installable packages. An unavailable registry
//! can confirm known aliases but cannot rule out an unscoped name collision.
use super::{Listing, Runtime, fs_store, nullable, package, registry, valid_name};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    sync::{Arc, LazyLock},
    time::Duration,
};
use tokio::{
    sync::{Mutex, watch},
    time::{Instant, timeout_at},
};

pub mod github;
pub mod npm;
mod readme;
pub use readme::Page;
mod package_data;

const MAX_LIST: usize = 1 << 20;
const KEEP: Duration = Duration::from_secs(600);
const RETRY: Duration = Duration::from_secs(60);
const READ: Duration = Duration::from_secs(6);
const GRACE: Duration = Duration::from_secs(3);

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Plugin {
    pub package: String,
    pub name: String,
    pub icon: String,
    #[serde(deserialize_with = "nullable")]
    pub providers: Vec<String>,
    pub community: bool,
    pub replaces: String,
    pub kind: String,
    #[serde(deserialize_with = "nullable")]
    pub summary: BTreeMap<String, String>,
}

fn parse(bytes: &[u8]) -> Option<Arc<[Plugin]>> {
    #[derive(Deserialize)]
    struct Registry {
        plugins: Vec<Plugin>,
    }
    let mut list = serde_json::from_slice::<Registry>(bytes).ok()?.plugins;
    list.retain(|p| p.community && valid_name(&p.package));
    for entry in &mut list {
        if entry.name.is_empty() {
            entry.name.clone_from(&entry.package);
        }
    }
    (!list.is_empty()).then(|| list.into())
}

fn bundled() -> Arc<[Plugin]> {
    static LIST: LazyLock<Arc<[Plugin]>> = LazyLock::new(|| {
        parse(include_bytes!("../../../../../plugin-host/market.json")).expect("bundled market")
    });
    LIST.clone()
}

fn known_icon(key: &str) -> Option<&'static str> {
    match key {
        "opencode-gemini-auth" | "google" => Some("gemini-color"),
        "opencode-antigravity-auth" => Some("antigravity-color"),
        "opencode-copilot-auth" | "github-copilot" => Some("githubcopilot"),
        "opencode-openai-codex-auth" | "oc-codex-multi-auth" | "openai" => Some("openai"),
        "@ex-machina/opencode-anthropic-auth" | "anthropic" => Some("claude-color"),
        "@servoy/opencode-kiro-auth" => Some("kiro-color"),
        "opencode-qoder-bridge" => Some("qoder"),
        _ => None,
    }
}

#[derive(Clone)]
pub struct Catalog {
    pub plugins: Arc<[Plugin]>,
    pub complete: bool,
}
impl Catalog {
    pub fn icon(&self, spec: &str, provider: &str) -> Option<&str> {
        let name = package(spec);
        let mut rows = self.plugins.iter().filter(|p| !p.icon.is_empty());
        rows.clone()
            .find(|p| p.package == name)
            .map(|p| p.icon.as_str())
            .or_else(|| known_icon(name))
            .or_else(|| {
                rows.find(|p| p.providers.iter().any(|id| id == provider))
                    .map(|p| p.icon.as_str())
            })
            .or_else(|| known_icon(provider))
    }

    /// E3 supplies the retired subscription aliases. Tagged repositories and
    /// npm search results never participate in resolving short names.
    pub fn resolve(&self, input: &str, replacements: &[Listing]) -> io::Result<String> {
        let entries: Vec<_> = self
            .plugins
            .iter()
            .map(|row| {
                let mut aliases = row.providers.clone();
                aliases.push(row.name.trim().to_owned());
                aliases.push(row.replaces.clone());
                Listing {
                    package: row.package.clone(),
                    aliases,
                }
            })
            .collect();
        registry::resolve_known(input, &entries, replacements, self.complete)
    }
}

struct State {
    last: Catalog,
    next: Option<Instant>,
    reading: Option<watch::Receiver<bool>>,
}

#[derive(Clone)]
pub struct Market {
    runtime: Runtime,
    state: Arc<Mutex<State>>,
}

fn source(rt: &Runtime) -> &str {
    rt.env
        .get("MAGPIE_PLUGIN_MARKET")
        .and_then(|s| s.to_str())
        .unwrap_or(&rt.sources.market)
}

impl Market {
    pub fn new(runtime: Runtime) -> Self {
        let cached = (source(&runtime) != "off")
            .then(|| {
                let path = runtime.env.cache.join("plugin-market.json");
                let bytes = fs_store::read(&path).ok()??;
                parse(&bytes)
            })
            .flatten();
        let last = Catalog {
            plugins: cached.unwrap_or_else(bundled),
            complete: false,
        };
        Self {
            runtime,
            state: Arc::new(Mutex::new(State {
                last,
                next: None,
                reading: None,
            })),
        }
    }

    pub async fn cached(&self) -> Catalog {
        self.state.lock().await.last.clone()
    }

    pub async fn reading(&self) -> bool {
        self.state.lock().await.reading.is_some()
    }

    /// Cold and explicit reads wait. A stale page answers at once and one
    /// independent refresh survives callers abandoning their wait.
    pub async fn read(&self, refresh: bool) -> Catalog {
        let mut state = self.state.lock().await;
        let cold = state.next.is_none();
        if source(&self.runtime) == "off"
            || (!refresh && state.next.is_some_and(|at| at > Instant::now()))
        {
            return state.last.clone();
        }
        state.last.complete = false;
        let mut wait = state
            .reading
            .get_or_insert_with(|| {
                let (done, wait) = watch::channel(false);
                let market = self.clone();
                tokio::spawn(async move {
                    let fresh = fetch(&market.runtime).await;
                    let mut state = market.state.lock().await;
                    state.last.complete = fresh.is_some();
                    if let Some(rows) = fresh {
                        state.last.plugins = rows;
                    }
                    state.next =
                        Some(Instant::now() + if state.last.complete { KEEP } else { RETRY });
                    state.reading = None;
                    done.send_replace(true);
                });
                wait
            })
            .clone();
        if !cold && !refresh {
            return state.last.clone();
        }
        drop(state);
        let _ = wait.wait_for(|done| *done).await;
        self.cached().await
    }
}

async fn fetch(rt: &Runtime) -> Option<Arc<[Plugin]>> {
    let mirror_enabled = rt.downloads().await.ok()?.mirror || rt.mirror;
    let end = Instant::now() + READ;
    let get = async |url: &str| {
        let bytes = timeout_at(end, rt.bytes(url, MAX_LIST)).await.ok()?.ok()?;
        Some((parse(&bytes)?, bytes))
    };
    let url = source(rt);
    let (rows, bytes) =
        if mirror_enabled && url == rt.sources.market && !rt.sources.market_mirror.is_empty() {
            let direct = get(url);
            let mirror = get(&rt.sources.market_mirror);
            tokio::pin!(direct, mirror);
            tokio::select! {
                biased;
                first = &mut direct => match first { Some(value) => value, None => mirror.await? },
                copy = &mut mirror => match copy {
                    None => direct.await?,
                    Some(value) => timeout_at(end.min(Instant::now() + GRACE), direct)
                        .await.ok().flatten().unwrap_or(value),
                }
            }
        } else {
            get(url).await?
        };
    let file = rt.env.cache.join("plugin-market.json");
    let _ = tokio::task::spawn_blocking(move || {
        fs_store::write_atomic(&file, &bytes, fs_store::Access::Private)
    })
    .await;
    Some(rows)
}

pub fn folder_readme(path: &Path) -> io::Result<Page> {
    use std::io::Read;
    let mut files = BTreeMap::new();
    for entry in std::fs::read_dir(path)?.take(8192) {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            files.insert(
                entry.file_name().to_string_lossy().to_ascii_lowercase(),
                entry.path(),
            );
        }
    }
    for name in ["readme.md", "readme.markdown", "readme.txt", "readme"] {
        if let Some(file) = files.get(name) {
            let mut bytes = Vec::new();
            std::fs::File::open(file)?
                .take(200 << 10)
                .read_to_end(&mut bytes)?;
            return Ok(Page {
                readme: String::from_utf8_lossy(&bytes).into_owned(),
                updated: file
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .ok()
                    .and_then(|t| t.try_into().ok()),
            });
        }
    }
    Err(io::ErrorKind::NotFound.into())
}

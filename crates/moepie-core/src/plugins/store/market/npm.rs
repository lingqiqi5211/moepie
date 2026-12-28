//! npm metadata shown on the marketplace. Store::check_updates reads the
//! current version independently, even when this page has a fresh answer.
use super::{
    super::{Store, npm_version},
    package_data::*,
    *,
};
use crate::clock::{Clock, SystemClock, Timestamp};
use serde_json::Value;
use std::collections::BTreeSet;
use tokio::{sync::Semaphore, time::timeout};

const WEEKLY: i64 = 3600;
const WAIT: Duration = Duration::from_secs(8);
const LIMIT: usize = 1000;

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Info {
    pub version: String,
    pub description: String,
    pub publisher: String,
    pub license: String,
    pub homepage: String,
    pub repository: String,
    pub weekly: u64,
    pub icon: String,
}

impl Info {
    fn from_manifest(doc: &Value) -> Self {
        let author = &doc["author"];
        let mut publisher = author
            .as_str()
            .map(|s| s.split(['<', '(']).next().unwrap_or_default().trim())
            .unwrap_or_else(|| field(author, "name"));
        if publisher.is_empty() {
            publisher = field(&doc["_npmUser"], "name");
        }
        Self {
            version: field(doc, "version").into(),
            description: field(doc, "description").into(),
            publisher: publisher.into(),
            license: field(doc, "license").into(),
            homepage: field(doc, "homepage").into(),
            repository: repo_url(&doc["repository"]),
            icon: icon(doc),
            weekly: 0,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    info: Info,
    at: String,
    #[serde(default, rename = "weeklyAt")]
    weekly_at: String,
}
fn age(now: Timestamp, at: &str) -> i64 {
    at.parse::<Timestamp>()
        .map(|t| now.as_second().saturating_sub(t.as_second()))
        .unwrap_or(i64::MAX)
}
impl Saved {
    fn known(&self, now: Timestamp) -> bool {
        !self.info.version.is_empty() || age(now, &self.at) < WEEKLY
    }
}

#[derive(Default)]
struct State {
    data: BTreeMap<String, Saved>,
    pending: BTreeMap<String, watch::Receiver<bool>>,
    saves: Vec<(String, watch::Sender<bool>)>,
    writing: bool,
}

#[derive(Default)]
pub struct Reading {
    pub entries: BTreeMap<String, Info>,
    pub asking: bool,
}

#[derive(Clone)]
pub struct Packages {
    store: Arc<Store>,
    state: Arc<Mutex<State>>,
    lanes: Arc<Semaphore>,
    clock: Arc<dyn Clock>,
}

impl Packages {
    pub fn new(store: Arc<Store>) -> Self {
        Self::with_clock(store, Arc::new(SystemClock))
    }
    pub fn with_clock(store: Arc<Store>, clock: Arc<dyn Clock>) -> Self {
        let file = store.runtime.env.cache.join("plugin-npm.json");
        let data = fs_store::read(&file)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            store,
            clock,
            state: Arc::new(Mutex::new(State {
                data,
                ..Default::default()
            })),
            lanes: Arc::new(Semaphore::new(6)),
        }
    }

    pub async fn cached(&self, names: &[&str]) -> Reading {
        let state = self.state.lock().await;
        let now = self.clock.now();
        let mut out = Reading::default();
        for &name in names.iter().take(LIMIT) {
            if let Some(saved) = state.data.get(name)
                && saved.known(now)
            {
                out.entries.insert(name.into(), saved.info.clone());
            }
            out.asking |= state.pending.contains_key(name);
        }
        out
    }

    pub async fn read(&self, names: &[&str], wait: bool) -> Reading {
        let end = Instant::now() + WAIT;
        let mut state = self.state.lock().await;
        let mut waits = Vec::new();
        let mut seen = BTreeSet::new();
        let now = self.clock.now();
        for &name in names.iter().take(LIMIT) {
            if !seen.insert(name) || !valid_name(name) {
                continue;
            }
            let old = state.data.get(name);
            let hold = wait || !old.is_some_and(|v| v.known(now));
            if let Some(rx) = state.pending.get(name) {
                if hold {
                    waits.push(rx.clone());
                }
                continue;
            }
            if state.pending.len() >= LIMIT
                || old.is_some_and(|v| age(now, &v.at) < KEEP.as_secs() as i64)
            {
                continue;
            }
            let (done, rx) = watch::channel(false);
            let this = self.clone();
            let old = old.cloned();
            state.pending.insert(name.into(), rx.clone());
            if hold {
                waits.push(rx);
            }
            let name = name.to_owned();
            tokio::spawn(async move {
                this.ask(name, old, done).await;
            });
        }
        drop(state);
        for mut rx in waits {
            if timeout_at(end, rx.wait_for(|v| *v)).await.is_err() {
                break;
            }
        }
        self.cached(names).await
    }

    async fn ask(&self, name: String, previous: Option<Saved>, done: watch::Sender<bool>) {
        let permit = self.lanes.acquire().await.expect("open npm lanes");
        let keep = previous.filter(|s| age(self.clock.now(), &s.weekly_at) < WEEKLY);
        let result = timeout(READ, query(&self.store, &name, keep.is_none())).await;
        drop(permit);
        let mut state = self.state.lock().await;
        let Ok(Ok(mut info)) = result else {
            state.pending.remove(&name);
            done.send_replace(true);
            return;
        };
        let at = self.clock.now().to_string();
        let weekly_at = if let Some(old) = keep {
            info.weekly = old.info.weekly;
            old.weekly_at
        } else {
            at.clone()
        };
        state.data.insert(
            name.clone(),
            Saved {
                info,
                at,
                weekly_at,
            },
        );
        state.saves.push((name, done));
        if state.writing {
            return;
        }
        state.writing = true;
        // Coalesce answers received during a save. Publish in order without
        // holding the metadata lock during serialization or disk I/O.
        while !state.saves.is_empty() {
            let batch = std::mem::take(&mut state.saves);
            let snapshot = state.data.clone();
            drop(state);
            let path = self.store.runtime.env.cache.join("plugin-npm.json");
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(bytes) = serde_json::to_vec(&snapshot) {
                    let _ = fs_store::write_atomic(&path, &bytes, fs_store::Access::Private);
                }
            })
            .await;
            state = self.state.lock().await;
            for (key, saved) in batch {
                state.pending.remove(&key);
                saved.send_replace(true);
            }
        }
        state.writing = false;
    }
}

async fn weekly(rt: &Runtime, name: &str) -> u64 {
    let url = format!(
        "{}/downloads/point/last-week/{}",
        rt.sources.npm_downloads,
        name.replace('/', "%2F")
    );
    json(rt.client.get(url), 64 << 10)
        .await
        .ok()
        .and_then(|d| d["downloads"].as_u64())
        .unwrap_or_default()
}

async fn query(store: &Store, name: &str, count: bool) -> io::Result<Info> {
    let (registry, branch, weekly) = tokio::join!(latest(store, name), dist(store, name), async {
        if count {
            weekly(&store.runtime, name).await
        } else {
            0
        }
    });
    let mut info = registry.as_ref().ok().map(Info::from_manifest);
    if let Ok(Some(pkg)) = &branch {
        let v = field(pkg, "latest");
        let manifest = &pkg["versions"][v]["manifest"];
        if manifest.is_object()
            && !v.is_empty()
            && info
                .as_ref()
                .is_none_or(|current| npm_version::newer(v, &current.version))
        {
            let mut next = Info::from_manifest(manifest);
            next.version = v.into();
            info = Some(next);
        }
    }
    match info {
        Some(info) => Ok(Info { weekly, ..info }),
        None if branch.is_ok() && registry.is_err_and(|e| e.kind() == io::ErrorKind::NotFound) => {
            Ok(Info::default())
        }
        None => Err(io::Error::other("package metadata unavailable")),
    }
}

pub struct Hit {
    pub package: String,
    pub info: Info,
}

async fn search(store: &Store, text: &str, pi: bool) -> io::Result<Vec<Hit>> {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("text", text)
        .append_pair("size", "30")
        .finish();
    let suffix = format!("-/v1/search?{query}");
    let rt = &store.runtime;
    let doc = match super::package_data::npm(store, "", &suffix, 4 << 20).await {
        Ok(doc) => doc,
        Err(_) if store.package_registry("").await?.base != rt.sources.npm => {
            json(
                rt.client.get(format!("{}/{suffix}", rt.sources.npm)),
                4 << 20,
            )
            .await?
        }
        Err(e) => return Err(e),
    };
    let mut hits = vec![];
    for item in doc["objects"]
        .as_array()
        .ok_or(io::ErrorKind::InvalidData)?
        .iter()
        .take(30)
    {
        let pkg = &item["package"];
        let name = field(pkg, "name");
        if !valid_name(name) {
            continue;
        }
        let keys: Vec<_> = pkg["keywords"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let terms = format!("{name} {}", keys.join(" ")).to_lowercase();
        let provider = terms.contains("provider") || terms.contains("auth");
        let relevant = if pi {
            provider && keys.contains(&"pi-package")
        } else {
            terms.contains("opencode") && (provider || terms.contains("plugin"))
        };
        if !relevant {
            continue;
        }
        let links = &pkg["links"];
        hits.push(Hit {
            package: name.into(),
            info: Info {
                homepage: field(links, "homepage").into(),
                repository: repo_url(&links["repository"]),
                publisher: field(&pkg["publisher"], "username").into(),
                weekly: item["downloads"]["weekly"].as_u64().unwrap_or_default(),
                ..Info::from_manifest(pkg)
            },
        });
    }
    Ok(hits)
}

impl Store {
    pub async fn search_plugins(&self, query: &str) -> io::Result<Vec<Hit>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(vec![]);
        }
        let first = format!("{q} opencode");
        let second = format!("keywords:pi-package {q}");
        let end = Instant::now() + Duration::from_secs(10);
        let (oc, pi) = tokio::join!(
            timeout_at(end, search(self, &first, false)),
            timeout_at(end, search(self, &second, true))
        );
        let oc = oc
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))
            .and_then(|r| r);
        let pi = pi
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))
            .and_then(|r| r);
        if oc.is_err() && pi.is_err() {
            return oc;
        }
        let mut seen = BTreeSet::new();
        Ok(oc
            .into_iter()
            .chain(pi)
            .flatten()
            .filter(|h| seen.insert(h.package.clone()))
            .collect())
    }
}

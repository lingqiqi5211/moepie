//! Unreviewed repositories. Their names never become marketplace aliases.
use super::{super::Store, package_data::*, source, *};
use crate::clock::{Clock, SystemClock};
use serde_json::Value;
use std::collections::BTreeSet;
use tokio::{sync::Semaphore, time::timeout};
use url::Url;

const PAGE: usize = 100;
const SEARCH: Duration = Duration::from_secs(60);
const WAIT: Duration = Duration::from_secs(8);
const EACH: Duration = Duration::from_secs(20);
const PARTIAL: Duration = Duration::from_secs(20);

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Tagged {
    pub spec: String,
    pub repo: String,
    pub url: String,
    pub owner: String,
    pub owner_avatar: String,
    pub description: String,
    pub stars: u64,
    pub license: String,
    pub pkg_license: String,
    pub pushed: String,
    pub package: String,
    pub version: String,
    pub kind: String,
    pub icon: String,
}

impl Tagged {
    fn from_item(item: &Value) -> Option<Self> {
        let repo = field(item, "full_name");
        let owner = field(&item["owner"], "login");
        if item["fork"] == true
            || item["archived"] == true
            || !valid_repo(repo)
            || owner.eq_ignore_ascii_case("magpie-community")
            || repo
                .split_once('/')?
                .0
                .eq_ignore_ascii_case("magpie-community")
        {
            return None;
        }
        let license = field(&item["license"], "spdx_id");
        Some(Self {
            spec: format!("github:{repo}"),
            repo: repo.into(),
            owner: owner.into(),
            owner_avatar: field(&item["owner"], "avatar_url").into(),
            url: field(item, "html_url").into(),
            description: field(item, "description").into(),
            stars: item["stargazers_count"].as_u64().unwrap_or_default(),
            pushed: field(item, "pushed_at").into(),
            license: if license == "NOASSERTION" {
                String::new()
            } else {
                license.into()
            },
            ..Self::default()
        })
    }

    fn refresh(&self, old: &Self) -> Self {
        let mut updated = self.clone();
        updated.spec.clone_from(&old.spec);
        updated.package.clone_from(&old.package);
        updated.pkg_license.clone_from(&old.pkg_license);
        updated.version.clone_from(&old.version);
        updated.kind.clone_from(&old.kind);
        updated.icon.clone_from(&old.icon);
        if updated.license.is_empty() {
            updated.license.clone_from(&old.pkg_license);
        }
        updated
    }

    fn key(&self) -> String {
        format!("{}@{}", self.repo.to_ascii_lowercase(), self.pushed)
    }
}

#[derive(Default, Clone)]
pub struct Report {
    pub repos: Arc<[Tagged]>,
    pub missing: usize,
    pub incomplete: bool,
    pub failure: Option<String>,
}

#[derive(Default)]
struct History {
    last: Report,
    next: Option<Instant>,
    reading: Option<watch::Receiver<bool>>,
}

#[derive(Clone)]
struct Answer {
    row: Option<Tagged>,
    retry: bool,
    recent: bool,
}

type Reads = BTreeMap<String, watch::Receiver<Option<Answer>>>;

#[derive(Clone)]
pub struct Github {
    store: Arc<Store>,
    history: Arc<Mutex<History>>,
    reads: Arc<Mutex<Reads>>,
    lanes: Arc<Semaphore>,
    clock: Arc<dyn Clock>,
}

fn file_time(clock: &dyn Clock) -> Option<std::time::SystemTime> {
    let millis = clock.now().as_millisecond();
    let span = Duration::from_millis(millis.unsigned_abs());
    if millis < 0 {
        std::time::UNIX_EPOCH.checked_sub(span)
    } else {
        std::time::UNIX_EPOCH.checked_add(span)
    }
}

impl Github {
    pub fn new(store: Arc<Store>) -> Self {
        Self::with_clock(store, Arc::new(SystemClock))
    }
    pub fn with_clock(store: Arc<Store>, clock: Arc<dyn Clock>) -> Self {
        let mut history = History::default();
        let path = store.runtime.env.cache.join("plugin-github.json");
        if source(&store.runtime) != "off"
            && let Ok(Some(bytes)) = fs_store::read(&path)
            && let Ok(rows) = serde_json::from_slice::<Vec<Tagged>>(&bytes)
        {
            history.last.repos = rows.into();
            if let Ok(at) = path.metadata().and_then(|m| m.modified())
                && let Some(now) = file_time(clock.as_ref())
                && let Ok(age) = now.duration_since(at)
                && age < KEEP
            {
                history.next = Some(Instant::now() + (KEEP - age));
            }
        }
        Self {
            clock,
            store,
            history: Arc::new(Mutex::new(history)),
            reads: Default::default(),
            lanes: Arc::new(Semaphore::new(12)),
        }
    }

    pub async fn tagged(&self, retry: bool) -> Report {
        if source(&self.store.runtime) == "off" {
            return Report::default();
        }
        let mut state = self.history.lock().await;
        if state.next.is_some_and(|next| Instant::now() < next) && !(retry && state.last.incomplete)
        {
            return state.last.clone();
        }
        let old = state.last.clone();
        let mut wait = state
            .reading
            .get_or_insert_with(|| {
                let (done, wait) = watch::channel(false);
                let this = self.clone();
                tokio::spawn(async move {
                    let (last, ttl) = this.refresh(old).await;
                    let mut state = this.history.lock().await;
                    state.last = last;
                    state.next = Some(Instant::now() + ttl);
                    state.reading = None;
                    done.send_replace(true);
                });
                wait
            })
            .clone();
        drop(state);
        let _ = wait.wait_for(|v| *v).await;
        self.history.lock().await.last.clone()
    }

    async fn search(&self) -> io::Result<Vec<(Tagged, String)>> {
        let rt = &self.store.runtime;
        let mut found = Vec::new();
        let mut seen = BTreeSet::new();
        for page in 1..=1000 / PAGE {
            let mut url = Url::parse(&format!("{}/search/repositories", rt.sources.github_api))
                .map_err(|_| io::ErrorKind::InvalidInput)?;
            url.query_pairs_mut()
                .append_pair("q", "topic:magpie-plugin archived:false fork:false")
                .append_pair("sort", "stars")
                .append_pair("order", "desc")
                .append_pair("per_page", &PAGE.to_string())
                .append_pair("page", &page.to_string());
            let bytes = timeout(SEARCH, rt.github_bytes(url.as_str(), 4 << 20))
                .await
                .map_err(|_| io::ErrorKind::TimedOut)??;
            let data: Value =
                serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
            let rows = data["items"].as_array().ok_or(io::ErrorKind::InvalidData)?;
            if data["incomplete_results"] == true || rows.len() > PAGE {
                return Err(io::ErrorKind::InvalidData.into());
            }
            for item in rows {
                if let Some(row) = Tagged::from_item(item)
                    && seen.insert(row.repo.to_ascii_lowercase())
                {
                    found.push((row, field(item, "default_branch").to_owned()));
                }
            }
            if rows.len() < PAGE
                || data["total_count"]
                    .as_u64()
                    .is_some_and(|n| (page * PAGE) as u64 >= n)
            {
                break;
            }
        }
        Ok(found)
    }

    async fn refresh(&self, old: Report) -> (Report, Duration) {
        let rows = match self.search().await {
            Ok(rows) => rows,
            Err(err) => {
                return (
                    Report {
                        incomplete: true,
                        failure: Some(err.to_string()),
                        ..old
                    },
                    RETRY,
                );
            }
        };
        let end = Instant::now() + WAIT;
        let mut reads = self.reads.lock().await;
        let previous = std::mem::take(&mut *reads);
        for (row, branch) in &rows {
            let key = row.key();
            let cached = previous.get(&key);
            let answer = cached.and_then(|rx| rx.borrow().clone());
            if let Some(cached) = cached
                && answer.as_ref().is_none_or(|a| !a.retry && !a.recent)
            {
                reads.insert(key, cached.clone());
            } else {
                reads.insert(key, self.start(row.clone(), branch.clone(), answer));
            }
        }
        let mut pending = reads.clone();
        drop(reads);
        for rx in pending.values_mut() {
            if timeout_at(end, rx.changed()).await.is_err() {
                break;
            }
        }
        let report = collect(rows, pending, &old);
        let ttl = if report.incomplete { PARTIAL } else { KEEP };
        let path = self.store.runtime.env.cache.join("plugin-github.json");
        let at = file_time(self.clock.as_ref()).and_then(|now| now.checked_sub(KEEP - ttl));
        let saved = report.repos.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(bytes) = serde_json::to_vec(saved.as_ref())
                && fs_store::write_atomic(&path, &bytes, fs_store::Access::Private).is_ok()
                && let Some(at) = at
                && let Ok(file) = fs_store::AppendFile::open(&path)
            {
                let _ = file.set_modified(at);
            }
        })
        .await;
        (report, ttl)
    }

    fn start(
        &self,
        row: Tagged,
        branch: String,
        last: Option<Answer>,
    ) -> watch::Receiver<Option<Answer>> {
        let (send, recv) = watch::channel(last);
        let store = self.store.clone();
        let clock = self.clock.clone();
        let lanes = self.lanes.clone();
        tokio::spawn(async move {
            let _permit = lanes.acquire().await.expect("open repository lanes");
            let result = timeout(EACH, inspect(&store, row.clone(), &branch)).await;
            let (value, retry) = match result {
                Ok(Ok(result)) => result,
                _ => (None, true),
            };
            let recent = row.pushed.parse::<jiff::Timestamp>().is_ok_and(|pushed| {
                clock.now().as_second().saturating_sub(pushed.as_second()) < KEEP.as_secs() as i64
            });
            if retry && value.is_none() && send.borrow().is_some() {
                return;
            }
            send.send_replace(Some(Answer {
                row: value,
                retry,
                recent,
            }));
        });
        recv
    }
}

fn collect(rows: Vec<(Tagged, String)>, reads: Reads, old: &Report) -> Report {
    let mut repos = Vec::new();
    let mut missing = 0;
    let mut incomplete = false;
    let prior: BTreeMap<_, _> = old
        .repos
        .iter()
        .map(|row| (row.repo.to_ascii_lowercase(), row))
        .collect();
    for (row, _) in rows {
        let answer = reads[&row.key()].borrow().clone();
        let retry = answer.as_ref().is_none_or(|a| a.retry);
        incomplete |= retry;
        if let Some(new) = answer.and_then(|a| a.row) {
            repos.push(row.refresh(&new));
        } else if retry {
            if let Some(saved) = prior.get(&row.repo.to_ascii_lowercase()) {
                repos.push(row.refresh(saved));
            } else {
                missing += 1;
            }
        }
    }
    Report {
        repos: repos.into(),
        missing,
        incomplete,
        failure: (missing > 0).then(|| "repository metadata unavailable".into()),
    }
}

fn entry(exports: &Value) -> Option<&str> {
    if let Some(s) = exports.as_str() {
        return (!s.is_empty()).then_some(s);
    }
    let map = exports.as_object()?;
    if let Some(root) = map.get(".") {
        return entry(root);
    }
    ["bun", "import", "default", "node", "require"]
        .iter()
        .find_map(|key| entry(map.get(*key)?))
}

fn module<'a>(pkg: &'a Value, row: &mut Tagged) -> &'a str {
    let main = field(pkg, "main");
    if main.is_empty() && pkg.get("exports").is_none() {
        let own = &pkg["magpie"];
        for (kind, file) in [
            ("middleware", field(own, "middleware")),
            ("agent", field(own, "agent")),
            ("page", field(&own["page"], "file")),
            ("hooks", field(own, "hooks")),
        ] {
            if !file.trim().is_empty() {
                row.kind = kind.into();
                return file;
            }
        }
    }
    entry(&pkg["exports"]).unwrap_or(if main.is_empty() { "index.js" } else { main })
}

fn raw(rt: &Runtime, repo: &str, branch: &str, file: &str) -> io::Result<Url> {
    let mut url = Url::parse(&rt.sources.github_raw).map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut path = url
        .path_segments_mut()
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    path.pop_if_empty()
        .extend(repo.split('/'))
        .push(if branch.is_empty() { "HEAD" } else { branch });
    for part in file.split('/') {
        if matches!(part, "" | ".") {
            continue;
        }
        if part == ".." || part.contains('\\') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        path.push(part);
    }
    drop(path);
    Ok(url)
}

async fn inspect(
    store: &Store,
    mut row: Tagged,
    branch: &str,
) -> io::Result<(Option<Tagged>, bool)> {
    let rt = &store.runtime;
    let url = raw(rt, &row.repo, branch, "package.json")?;
    let pkg = match json(rt.client.get(url), 2 << 20).await {
        Ok(pkg) if valid_name(field(&pkg, "name")) => pkg,
        Err(e)
            if !matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidData
            ) =>
        {
            return Err(e);
        }
        _ => return Ok((None, false)),
    };
    row.package = field(&pkg, "name").into();
    row.version = field(&pkg, "version").into();
    row.pkg_license = field(&pkg, "license").trim().into();
    row.icon = icon(&pkg);
    let mut file = module(&pkg, &mut row);
    let mut retry = false;
    match latest(store, &row.package).await {
        Ok(info)
            if repo_name(&repo_url(&info["repository"]))
                .is_some_and(|repo| repo.eq_ignore_ascii_case(&row.repo)) =>
        {
            row.spec.clone_from(&row.package);
            row.version = field(&info, "version").into();
            if !field(&info, "main").is_empty() || info.get("exports").is_some() {
                return Ok((Some(row), false));
            }
            if row.kind.is_empty() {
                file = "index.js";
            }
        }
        Err(e) => retry = e.kind() != io::ErrorKind::NotFound,
        _ => {}
    }
    if Path::new(file).extension().is_some() {
        let Ok(url) = raw(rt, &row.repo, branch, file) else {
            return Ok((None, false));
        };
        match rt.client.get(url).send().await {
            Ok(res) if res.status().as_u16() == 404 => return Ok((None, retry)),
            Ok(res) if res.status().is_success() => {}
            _ => retry = true,
        }
    }
    Ok((Some(row), retry))
}

pub(super) async fn readme(rt: &Runtime, repo: &str) -> io::Result<String> {
    let mut last = io::ErrorKind::NotFound.into();
    for file in ["README.md", "readme.md", "Readme.md", "README"] {
        match bytes(rt.client.get(raw(rt, repo, "HEAD", file)?), 200 << 10).await {
            Ok(data) => return Ok(String::from_utf8_lossy(&data).into_owned()),
            Err(e) if e.kind() != io::ErrorKind::NotFound => last = e,
            _ => {}
        }
    }
    Err(last)
}

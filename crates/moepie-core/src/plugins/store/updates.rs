use super::*;
use jiff::Timestamp;

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Updates {
    pub checked: String,
    #[serde(deserialize_with = "nullable")]
    pub waiting: Vec<Waiting>,
    #[serde(deserialize_with = "nullable")]
    pub updated: Vec<Updated>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Waiting {
    pub spec: String,
    pub package: String,
    pub version: String,
    pub latest: String,
    #[serde(default)]
    pub git: bool,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Updated {
    pub package: String,
    pub from: String,
    pub to: String,
    pub at: String,
}

fn commit(s: &str) -> bool {
    (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn same_commit(a: &str, b: &str) -> bool {
    commit(a) && commit(b) && (a.starts_with(b) || b.starts_with(a))
}

impl Store {
    pub fn git_commit(&self, spec: &str) -> Option<String> {
        if !git(spec) {
            return None;
        }
        let dir = self.target(spec).ok()?;
        if !dir.is_dir() {
            return None;
        }
        let tag = std::fs::read_to_string(dir.join(".bun-tag")).unwrap_or_default();
        // Git clones use the full SHA, GitHub archives use owner-project-<short SHA>.
        let sha = tag.trim().rsplit('-').next()?;
        if commit(sha) {
            return Some(sha.to_ascii_lowercase());
        }
        let lock = std::fs::read_to_string(self.dir.join("bun.lock")).ok()?;
        let name = self.name(spec);
        let key = format!("\"{name}\"");
        let package = format!("\"{name}@");
        // Only the first element of this package's resolution array identifies
        // the installed commit. Later fields can include other Git dependencies.
        lock.lines().find_map(|line| {
            let value = line
                .trim_start()
                .strip_prefix(&key)?
                .trim_start()
                .strip_prefix(':')?;
            let resolved = value
                .trim_start()
                .strip_prefix('[')?
                .trim_start()
                .strip_prefix(&package)?;
            let (_, sha) = resolved.split_once('"')?.0.rsplit_once('#')?;
            commit(sha).then(|| sha.to_ascii_lowercase())
        })
    }
    pub(super) fn remote_url(&self, spec: &str) -> Option<String> {
        let repo = spec.split('#').next()?;
        if repo.contains("://") {
            return Some(repo.trim_start_matches("git+").to_owned());
        }
        let (service, repo) = repo.split_once(':').unwrap_or(("github", repo));
        let base = self.runtime.sources.repositories.get(service)?;
        Some(format!("{base}/{repo}"))
    }
    async fn head(&self, spec: &str) -> Option<String> {
        let branch = spec.split_once('#').map_or("", |(_, r)| r);
        if commit(branch) {
            return Some(branch.to_lowercase());
        }
        if branch.starts_with("semver:") {
            return None;
        }
        let sources = &self.runtime.sources;
        let remote = self.remote_url(spec)?;
        if let Some(project) = remote
            .strip_prefix(sources.repositories.get("github")?)
            .and_then(|s| s.strip_prefix('/'))
        {
            let mut url = url::Url::parse(&format!(
                "{}/repos/{}/commits",
                sources.github_api,
                project.trim_end_matches(".git")
            ))
            .ok()?;
            url.query_pairs_mut().append_pair("per_page", "1");
            if !branch.is_empty() {
                url.query_pairs_mut().append_pair("sha", branch);
            }
            let body = self
                .runtime
                .github_bytes(url.as_str(), 1 << 20)
                .await
                .ok()?;
            let data: Value = serde_json::from_slice(&body).ok()?;
            return data[0]["sha"]
                .as_str()
                .filter(|s| commit(s))
                .map(String::from);
        }
        let command = self
            .runtime
            .env
            .command(Path::new("git"), &self.dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
            .args(["ls-remote", "--", &remote]);
        let refs = if branch.is_empty() {
            vec!["HEAD".into()]
        } else {
            vec![
                format!("refs/tags/{branch}^{{}}"),
                format!("refs/heads/{branch}"),
                format!("refs/tags/{branch}"),
            ]
        };
        let result = command
            .args(&refs)
            .output(Duration::from_secs(20))
            .await
            .ok()?;
        let lines = String::from_utf8_lossy(&result.stdout);
        refs.iter().find_map(|r| {
            lines
                .lines()
                .filter_map(|s| s.split_once('\t'))
                .find(|(sha, key)| *key == r && commit(sha))
                .map(|(sha, _)| sha.to_owned())
        })
    }
    async fn latest(&self, name: &str) -> Option<String> {
        if !valid_name(name) {
            return None;
        }
        let registry = self.package_registry(name).await.ok()?;
        let mut versions = vec![];
        let mut bases = vec![&registry.base];
        if registry.mirror {
            bases.push(&self.runtime.sources.npm);
        }
        for base in bases {
            let mut req = self
                .runtime
                .client
                .get(format!("{base}/{}/latest", name.replace('/', "%2f")))
                .timeout(Duration::from_secs(6));
            if let Some(token) = &registry.token
                && *base == registry.base
            {
                req = req.bearer_auth(token);
            }
            if let Ok(mut res) = req.send().await
                && res.status().is_success()
            {
                let mut bytes = vec![];
                while let Ok(Some(part)) = res.chunk().await {
                    if bytes.len() + part.len() > 1 << 20 {
                        bytes.clear();
                        break;
                    }
                    bytes.extend_from_slice(&part);
                }
                if let Ok(v) = serde_json::from_slice::<Value>(&bytes)
                    && let Some(s) = v["version"].as_str()
                {
                    versions.push(s.to_owned());
                }
            }
        }
        if name.starts_with("@magpie-community/")
            && !self.runtime.sources.dist.is_empty()
            && let Ok(bytes) = self
                .runtime
                .bytes(
                    &format!("{}/index.json", self.runtime.sources.dist),
                    16 << 20,
                )
                .await
            && let Ok(index) = serde_json::from_slice::<Value>(&bytes)
            && let Some(v) = index["packages"][name]["latest"].as_str()
        {
            versions.push(v.to_owned());
        }
        versions
            .into_iter()
            .filter(|s| npm_version::candidate(s))
            .reduce(|best, next| {
                if npm_version::newer(&next, &best) {
                    next
                } else {
                    best
                }
            })
    }
    // A failed lookup cannot prove a previously held update went away.
    async fn pending(&self, e: &Entry) -> Result<Option<Waiting>, ()> {
        let spec = &e.spec;
        if e.off || local(spec) {
            return Ok(None);
        }
        let (have, latest) = if git(spec) {
            let Some(have) = self.git_commit(spec) else {
                return Ok(None);
            };
            let latest = self.head(spec).await.ok_or(())?;
            if same_commit(&have, &latest) {
                return Ok(None);
            }
            (have, latest)
        } else {
            let Some(have) = self.installed(spec) else {
                return Ok(None);
            };
            let latest = self.latest(package(spec)).await.ok_or(())?;
            if !npm_version::newer(&latest, &have) {
                return Ok(None);
            }
            (have, latest)
        };
        Ok(Some(Waiting {
            spec: spec.clone(),
            package: self.name(spec),
            version: have,
            latest,
            git: git(spec),
        }))
    }
    pub async fn update(&self, item: &Waiting) -> io::Result<()> {
        self.apply_update(item).await.map(|_| ())
    }
    async fn apply_update(&self, item: &Waiting) -> io::Result<String> {
        if item.git != git(&item.spec) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if !item.git {
            if !valid_name(package(&item.spec)) || !npm_version::candidate(&item.latest) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            self.reinstall(&item.spec, Some(&item.latest)).await?;
            return Ok(item.latest.clone());
        }
        let spec = &item.spec;
        if !commit(&item.latest) || spec.split_once('#').is_some_and(|(_, r)| commit(r)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let _permit = self.lock_entry(spec).await?;
        // Resolve the dependency from the current manifest, never a stale UI name.
        let name = self.name(spec);
        if !valid_name(&name) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let exe = self.runtime.ready().await?;
        let registry = self.package_registry(&name).await?;
        let mut expected = item.latest.clone();
        for attempt in 0..2 {
            // Repeating `add` keeps the locked SHA even when the branch moves.
            self.command(&exe, "update", &name, registry.bun_default.as_deref())
                .await?;
            let installed = self
                .git_commit(spec)
                .ok_or_else(|| io::Error::other("missing Git revision"))?;
            if same_commit(&installed, &expected) {
                return Ok(expected);
            }
            // The branch may have moved again between the check and the click.
            expected = self
                .head(spec)
                .await
                .ok_or_else(|| io::Error::other("cannot confirm Git revision"))?;
            if same_commit(&installed, &expected) {
                return Ok(expected);
            }
            if attempt != 0 || !self.refresh_git_cache(spec).await? {
                break;
            }
        }
        Err(io::Error::other("Git revision did not advance"))
    }
    pub async fn check_updates(&self, now: Timestamp, busy: bool) -> io::Result<Updates> {
        self.check_with(now, busy, None, &mut || {}).await
    }
    /// Check activity after the remote lookup, just before replacing a package.
    pub async fn scheduled_updates(
        &self,
        now: Timestamp,
        host: &Host,
        wait: &mut UpdateWait,
    ) -> io::Result<Updates> {
        self.check_with(now, false, Some((host, wait)), &mut || {})
            .await
    }

    /// Repair first, then look for upgrades even if a repair failed. Notify
    /// after each confirmed install so a later error or cancellation cannot
    /// hide an earlier change from the serving directory.
    pub async fn maintain_packages(
        &self,
        now: Timestamp,
        host: &Host,
        wait: &mut UpdateWait,
        mut installed: impl FnMut(),
    ) -> io::Result<()> {
        let repair = self.repair_with(&mut installed).await;
        let update = self
            .check_with(now, false, Some((host, wait)), &mut installed)
            .await;
        repair.and(update).map(|_| ())
    }

    async fn check_with(
        &self,
        now: Timestamp,
        busy: bool,
        mut schedule: Option<(&Host, &mut UpdateWait)>,
        installed: &mut impl FnMut(),
    ) -> io::Result<Updates> {
        let state = StateFile::<Updates>::new(
            self.runtime.env.root.join("plugin-updates.json"),
            Arc::new(SystemClock),
        );
        let mut waiting = vec![];
        let mut made = vec![];
        let mut first = None;
        let entries = self.read()?.plugins;
        if let Some((_, wait)) = &mut schedule {
            wait.retain(&entries);
        }
        for e in entries {
            let Ok(candidate) = self.pending(&e).await else {
                continue;
            };
            let Some(item) = candidate else {
                if let Some((_, wait)) = &mut schedule {
                    wait.forget(&e.spec);
                }
                continue;
            };
            if !e.automatic() || busy {
                waiting.push(item);
                continue;
            }
            if let Some((host, wait)) = &mut schedule
                && wait.defer(&e.spec, host.quiet_in())
            {
                waiting.push(item);
                continue;
            }
            let to = match self.apply_update(&item).await {
                Ok(to) => to,
                Err(error) => {
                    first.get_or_insert(error);
                    waiting.push(item);
                    continue;
                }
            };
            installed();
            made.push(Updated {
                package: item.package,
                from: item.version,
                to,
                at: now.to_string(),
            });
        }
        state
            .update(|s| {
                s.checked = now.to_string();
                s.waiting = waiting;
                s.updated.extend(made);
                s.updated.drain(..s.updated.len().saturating_sub(20));
            })
            .map_err(io::Error::other)?;
        if let Some(error) = first {
            return Err(error);
        }
        let current = state
            .read()
            .map_err(io::Error::other)?
            .ok_or(io::ErrorKind::NotFound)?;
        Ok((*current.value).clone())
    }
    pub async fn repair_missing(&self) -> io::Result<usize> {
        self.repair_with(&mut || {}).await
    }

    async fn repair_with(&self, installed: &mut impl FnMut()) -> io::Result<usize> {
        let mut count = 0;
        let mut failure = None;
        for e in self.read()?.plugins {
            if !local(&e.spec) && self.installed(&e.spec).is_none() {
                match self.reinstall(&e.spec, None).await {
                    Ok(()) => {
                        count += 1;
                        if self.installed(&e.spec).is_some() {
                            installed();
                        }
                    }
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
            }
        }
        failure.map_or(Ok(count), Err)
    }
}

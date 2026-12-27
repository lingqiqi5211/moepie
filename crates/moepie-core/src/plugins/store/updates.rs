use super::super::bun::version;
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
impl Store {
    pub fn git_commit(&self, spec: &str) -> Option<String> {
        let dir = self.target(spec).ok()?;
        let tag = std::fs::read_to_string(dir.join(".bun-tag")).unwrap_or_default();
        if let Some(sha) = tag
            .split(|c: char| !c.is_ascii_hexdigit())
            .rfind(|s| commit(s))
        {
            return Some(sha.into());
        }
        let lock = std::fs::read_to_string(self.dir.join("bun.lock")).ok()?;
        let name = self.name(spec);
        let line = lock
            .lines()
            .find(|l| l.trim_start().starts_with(&format!("\"{name}\": [")))?;
        line.split('#')
            .skip(1)
            .filter_map(|s| s.split('"').next())
            .find(|s| commit(s))
            .map(String::from)
    }
    async fn head(&self, spec: &str) -> Option<String> {
        let (repo, branch) = spec.split_once('#').unwrap_or((spec, ""));
        if commit(branch) {
            return Some(branch.to_lowercase());
        }
        if branch.starts_with("semver:") {
            return None;
        }
        let sources = &self.runtime.sources;
        let remote = if repo.contains("://") {
            repo.trim_start_matches("git+").to_owned()
        } else {
            let (service, repo) = repo.split_once(':').unwrap_or(("github", repo));
            format!("{}/{repo}", sources.repositories.get(service)?)
        };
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
            let body = self.runtime.bytes(url.as_str(), 1 << 20).await.ok()?;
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
        let registry = self.registry_for(name).ok()?;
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
            .filter(|s| version(s).is_some())
            .max_by_key(|s| version(s))
    }
    async fn pending(&self, e: &Entry) -> Option<Waiting> {
        let spec = &e.spec;
        if e.off || local(spec) {
            return None;
        }
        let (have, latest) = if git(spec) {
            let have = self.git_commit(spec)?;
            let latest = self.head(spec).await?;
            if have.starts_with(&latest) || latest.starts_with(&have) {
                return None;
            }
            (have, latest)
        } else {
            let have = self.installed(spec)?;
            let latest = self.latest(package(spec)).await?;
            if version(&latest) <= version(&have) {
                return None;
            }
            (have, latest)
        };
        Some(Waiting {
            spec: spec.clone(),
            package: self.name(spec),
            version: have,
            latest,
            git: git(spec),
        })
    }
    pub async fn update(&self, item: &Waiting) -> io::Result<()> {
        if item.git {
            self.reinstall(&item.spec, None).await?;
            if !self
                .git_commit(&item.spec)
                .is_some_and(|v| v.starts_with(&item.latest) || item.latest.starts_with(&v))
            {
                return Err(io::Error::other("Git revision did not advance"));
            }
            Ok(())
        } else {
            if version(&item.latest).is_none() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            self.reinstall(&item.spec, Some(&item.latest)).await
        }
    }
    /// Called hourly. E2 supplies whether the current generation has active calls.
    pub async fn check_updates(&self, now: Timestamp, busy: bool) -> io::Result<Updates> {
        let state = StateFile::<Updates>::new(
            self.runtime.env.root.join("plugin-updates.json"),
            Arc::new(SystemClock),
        );
        let mut waiting = vec![];
        let mut made = vec![];
        let mut first = None;
        for e in self.read()?.plugins {
            let Some(item) = self.pending(&e).await else {
                continue;
            };
            if !e.automatic() || busy {
                waiting.push(item);
                continue;
            }
            if let Err(error) = self.update(&item).await {
                first.get_or_insert(error);
                waiting.push(item);
                continue;
            }
            made.push(Updated {
                package: item.package,
                from: item.version,
                to: item.latest,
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
        let mut count = 0;
        let mut failure = None;
        for e in self.read()?.plugins {
            if !local(&e.spec) && self.installed(&e.spec).is_none() {
                match self.reinstall(&e.spec, None).await {
                    Ok(()) => count += 1,
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
            }
        }
        failure.map_or(Ok(count), Err)
    }
}

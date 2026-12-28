//! GitHub API only. Release archives, repository contents, marketplace
//! mirrors and npm use separate unsigned or registry-scoped requests.
use super::{Duration, Runtime, io};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::SystemTime,
};
use url::Url;

// Private to one Runtime and its clones. Store the last 32 refusals only.
const REFUSALS: usize = 32;
type Refusals = VecDeque<([u8; 32], SystemTime)>;

#[derive(Default, Clone)]
pub(super) struct Tokens {
    source: Arc<str>,
    settings: Option<Arc<str>>,
    refused: Arc<Mutex<Refusals>>,
}

impl Tokens {
    pub(super) fn for_source(source: &str) -> Self {
        Self {
            source: source.into(),
            ..Self::default()
        }
    }

    fn refused(&self, token: &str) -> Option<SystemTime> {
        let key: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        self.refused
            .lock()
            .unwrap()
            .iter()
            .find(|(id, _)| *id == key)
            .map(|(_, at)| *at)
    }

    fn reject(&self, token: &str) {
        let key: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let mut records = self.refused.lock().unwrap();
        records.retain(|(id, _)| *id != key);
        if records.len() == REFUSALS {
            records.pop_front();
        }
        records.push_back((key, SystemTime::now()));
    }
}

impl Runtime {
    /// Explicit settings take precedence even when refused. Keep the value
    /// out of Environment, whose variables are used for launching processes.
    pub fn set_github_token(&mut self, value: Option<&str>) {
        self.github.settings = value
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(Into::into);
    }

    pub fn github_refused(&self) -> Option<SystemTime> {
        if self.github.source.as_ref() != self.sources.github_api {
            return None;
        }
        let saved = crate::migrate::PluginDownloads::read(&self.env.root).ok()?;
        self.github
            .refused(self.configured_token(saved.github.as_deref())?)
    }

    fn configured_token<'a>(&'a self, saved: Option<&'a str>) -> Option<&'a str> {
        self.github
            .settings
            .as_deref()
            .or_else(|| saved.map(str::trim).filter(|s| !s.is_empty()))
    }

    fn api_token<'a>(&'a self, saved: Option<&'a str>) -> Option<&'a str> {
        if self.github.source.as_ref() != self.sources.github_api {
            return None;
        }
        if let Some(value) = self.configured_token(saved) {
            return self.github.refused(value).is_none().then_some(value);
        }
        ["GITHUB_TOKEN", "GH_TOKEN"]
            .into_iter()
            .filter_map(|key| self.env.get(key)?.to_str().map(str::trim))
            .find(|t| self.github.refused(t).is_none())
    }

    pub(in crate::plugins) async fn github_bytes(
        &self,
        url: &str,
        max: usize,
    ) -> io::Result<Vec<u8>> {
        let parse = |raw: &str| Url::parse(raw).map_err(|_| io::ErrorKind::InvalidInput);
        let api = parse(&self.sources.github_api)?;
        let path = parse(url)?;
        if path.origin() != api.origin()
            || !path
                .path()
                .starts_with(&format!("{}/", api.path().trim_end_matches('/')))
            || !path.username().is_empty()
            || path.password().is_some()
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let settings = self.downloads().await?;
        let mut token = self.api_token(settings.github.as_deref());
        loop {
            let mut req = self
                .client
                .get(path.clone())
                .timeout(Duration::from_secs(60))
                .header("user-agent", "magpie")
                .header("accept", "application/json");
            if let Some(value) = token {
                req = req.bearer_auth(value);
            }
            let res = req
                .send()
                .await
                .map_err(|_| io::Error::other("GitHub API unavailable"))?;
            if res.url() != &path || res.status().is_redirection() {
                return Err(io::Error::other("unexpected GitHub redirect"));
            }
            if res.status() == reqwest::StatusCode::UNAUTHORIZED
                && let Some(value) = token.take()
            {
                self.github.reject(value);
                continue;
            }
            let response = res.error_for_status().map_err(|e| {
                match e.status().map(|status| status.as_u16()) {
                    Some(403 | 429) => io::Error::other("GitHub API limited or denied"),
                    Some(401) => io::Error::other("GitHub API refused authorization"),
                    _ => io::Error::other("GitHub API unavailable"),
                }
            })?;
            return Self::bounded(response, max).await;
        }
    }
}

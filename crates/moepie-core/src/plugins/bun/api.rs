//! GitHub API only. Release archives, repository contents, marketplace
//! mirrors and npm use separate unsigned or registry-scoped requests.
use super::{Duration, Runtime, io};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::SystemTime,
};
use url::Url;

#[derive(Default, Clone)]
pub(super) struct Tokens {
    settings: Option<Arc<str>>,
    refused: Arc<Mutex<BTreeMap<[u8; 32], SystemTime>>>,
}

impl Tokens {
    fn refused(&self, token: &str) -> Option<SystemTime> {
        let key: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        self.refused.lock().unwrap().get(&key).copied()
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
        self.github.refused(self.github.settings.as_deref()?)
    }

    fn api_token(&self) -> Option<&str> {
        if let Some(value) = self.github.settings.as_deref() {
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
        let mut token = self.api_token();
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
            if res.url().origin() != api.origin() {
                return Err(io::Error::other("unexpected GitHub redirect"));
            }
            if res.status() == reqwest::StatusCode::UNAUTHORIZED
                && let Some(value) = token.take()
            {
                self.github
                    .refused
                    .lock()
                    .unwrap()
                    .insert(Sha256::digest(value.as_bytes()).into(), SystemTime::now());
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

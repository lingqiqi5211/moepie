//! Per-identity in-memory tokens. A leader owns the sender until the
//! exchange finishes. Dropping the leader closes it and releases waiters
//! to elect a new leader, without caching a cancellation as a failure.
use super::{
    Vertex,
    paths::{CredentialPaths, Source},
};
use crate::{
    catalog::Outbound,
    clock::{Clock, SystemClock},
    providers::{Conversation, ProviderSettings, remote::protected_header},
};
use reqwest::{
    Request, Response, Url,
    header::{HeaderName, HeaderValue},
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use thiserror::Error;
use tokio::{sync::watch, time::timeout};

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum VertexError {
    #[error("request outside this Vertex AI project and location")]
    Address,
    #[error("invalid Vertex AI request header")]
    Header,
    #[error("Google credentials require an absolute path or a home-relative path")]
    Path,
    #[error("cannot read the selected credentials file ({0:?})")]
    File(Source),
    #[error("invalid Google credentials: {0}")]
    Credentials(&'static str),
    #[error("Google sign-in refused ({0}), {1}")]
    SignIn(u16, &'static str),
    #[error("token service returned HTTP {0}")]
    Status(u16),
    #[error("IAM refused impersonation (403), check roles/iam.serviceAccountTokenCreator")]
    Permission,
    #[error("invalid token service response")]
    Response,
    #[error("token exchange timed out")]
    Timeout,
    #[error("Vertex AI network request failed")]
    Network,
}

pub(super) struct Token {
    pub value: HeaderValue,
    pub expires: i64,
}
type ResultToken = Result<Arc<Token>, VertexError>;
type Stamp = (u64, SystemTime);
type Identity = (PathBuf, String);
#[derive(Default)]
struct State {
    cached: Option<(Stamp, i64, Arc<Token>)>,
    running: Option<watch::Receiver<Option<ResultToken>>>,
}

pub struct VertexClient {
    pub(super) http: Arc<dyn Outbound>,
    pub(super) paths: CredentialPaths,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) oauth: String,
    pub(super) iam: String,
    deadline: Duration,
    tokens: Mutex<HashMap<Identity, State>>,
}
struct InferenceEndpoint<'a> {
    vertex: &'a Vertex,
    base: &'a str,
}

impl VertexClient {
    pub fn new(http: Arc<dyn Outbound>, paths: CredentialPaths) -> Self {
        Self {
            http,
            paths,
            clock: Arc::new(SystemClock),
            oauth: "https://oauth2.googleapis.com/token".into(),
            iam: "https://iamcredentials.googleapis.com/v1".into(),
            deadline: Duration::from_secs(30),
            tokens: Mutex::default(),
        }
    }
    pub fn with_timeout(mut self, duration: Duration) -> Self {
        self.deadline = self.deadline.min(duration);
        self
    }
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }
    pub(super) fn client(
        &self,
        at: &Url,
        proxy: Option<&str>,
    ) -> Result<reqwest::Client, VertexError> {
        self.http
            .shared(at, proxy)
            .map(crate::catalog::DirectClient::into_client)
            .map_err(|_| VertexError::Network)
    }
    /// Check the destination before reading credentials. The only place an
    /// access token is attached to an inference request is here.
    pub async fn send(
        &self,
        provider: &ProviderSettings,
        request: Request,
        ids: Conversation<'_>,
    ) -> Result<Response, VertexError> {
        let vertex = provider
            .vertex()
            .ok()
            .flatten()
            .ok_or(VertexError::Address)?;
        let base = vertex.base().map_err(|_| VertexError::Address)?;
        self.send_at(
            provider,
            request,
            ids,
            InferenceEndpoint {
                vertex: &vertex,
                base: &base,
            },
        )
        .await
    }
    async fn send_at(
        &self,
        provider: &ProviderSettings,
        mut request: Request,
        ids: Conversation<'_>,
        endpoint: InferenceEndpoint<'_>,
    ) -> Result<Response, VertexError> {
        let InferenceEndpoint { vertex, base } = endpoint;
        if !allowed(request.url(), base) {
            return Err(VertexError::Address);
        }
        let proxy = provider.proxy.as_deref();
        let client = self
            .http
            .for_request(request.url(), proxy)
            .await
            .map_err(|_| VertexError::Network)?
            .into_client();
        Self::apply_headers(provider, &mut request, ids)?;
        let token = self.access(vertex, proxy).await?;
        request
            .headers_mut()
            .insert("authorization", token.value.clone());
        client
            .execute(request)
            .await
            .map_err(|_| VertexError::Network)
    }
    /// Prepare a request for the provider's configured project without opening ADC.
    #[doc(hidden)]
    pub fn prepare(
        provider: &ProviderSettings,
        request: &mut Request,
        ids: Conversation<'_>,
    ) -> Result<(), VertexError> {
        let base = provider
            .vertex()
            .ok()
            .flatten()
            .ok_or(VertexError::Address)?
            .base()
            .map_err(|_| VertexError::Address)?;
        if !allowed(request.url(), &base) {
            return Err(VertexError::Address);
        }
        Self::apply_headers(provider, request, ids)
    }
    fn apply_headers(
        provider: &ProviderSettings,
        request: &mut Request,
        ids: Conversation<'_>,
    ) -> Result<(), VertexError> {
        let headers = request.headers_mut();
        let blocked: Vec<_> = headers
            .keys()
            .filter(|name| forbidden(name.as_str()))
            .cloned()
            .collect();
        for key in blocked {
            headers.remove(key);
        }
        for (k, v) in provider.request_headers(ids) {
            if forbidden(&k) {
                continue;
            }
            let name = HeaderName::from_bytes(k.as_bytes()).map_err(|_| VertexError::Header)?;
            let mut value = HeaderValue::from_str(&v).map_err(|_| VertexError::Header)?;
            value.set_sensitive(true);
            if name == "anthropic-beta" {
                headers.append(name, value);
            } else {
                headers.insert(name, value);
            }
        }
        Ok(())
    }
    async fn access(&self, v: &Vertex, proxy: Option<&str>) -> ResultToken {
        let (file, source) = self.paths.resolve(&v.credentials)?;
        let key = (file, v.impersonate.clone());
        loop {
            let (tx, mut rx, cached) = {
                let mut entries = self.tokens.lock().unwrap();
                let state = entries.entry(key.clone()).or_default();
                match &state.running {
                    Some(rx) if rx.has_changed().is_ok() => (None, rx.clone(), None),
                    _ => {
                        let (tx, rx) = watch::channel(None);
                        state.running = Some(rx.clone());
                        (Some(tx), rx, state.cached.clone())
                    }
                }
            };
            if let Some(tx) = tx {
                let result = timeout(self.deadline, async {
                    let st = tokio::fs::metadata(&key.0)
                        .await
                        .map_err(|_| VertexError::File(source))?;
                    if !st.is_file() {
                        return Err(VertexError::File(source));
                    }
                    let stamp = (
                        st.len(),
                        st.modified().map_err(|_| VertexError::File(source))?,
                    );
                    let now = self.clock.now().as_second();
                    if let Some((old, issued, token)) = cached
                        && old == stamp
                        && now >= issued
                        && now.saturating_add(300) < token.expires
                    {
                        return Ok(token);
                    }
                    let token = Arc::new(self.mint(&key.0, source, &key.1, proxy).await?);
                    self.tokens.lock().unwrap().get_mut(&key).unwrap().cached =
                        Some((stamp, self.clock.now().as_second(), token.clone()));
                    Ok(token)
                })
                .await
                .unwrap_or(Err(VertexError::Timeout));
                let mut entries = self.tokens.lock().unwrap();
                entries.get_mut(&key).unwrap().running = None;
                tx.send_replace(Some(result.clone()));
                return result;
            }
            if rx.changed().await.is_ok()
                && let Some(result) = rx.borrow_and_update().clone()
            {
                return result;
            }
        }
    }
}
fn forbidden(name: &str) -> bool {
    protected_header(name)
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "authorization"
                | "x-goog-api-key"
                | "x-goog-user-project"
                | "x-http-method-override"
                | "x-original-url"
                | "x-rewrite-url"
                | "x-forwarded-host"
        )
}
fn allowed(at: &Url, base: &str) -> bool {
    if at.fragment().is_some() || !at.username().is_empty() || at.password().is_some() {
        return false;
    }
    let Some(tail) = at.as_str().strip_prefix(base) else {
        return false;
    };
    let path = tail.split('?').next().unwrap_or_default();
    if path == "/endpoints/openapi/chat/completions" {
        return true;
    }
    let Some((prefix, verb)) = path.rsplit_once(':') else {
        return false;
    };
    let model = match verb {
        "generateContent" | "streamGenerateContent" | "countTokens" => {
            prefix.strip_prefix("/publishers/google/models/")
        }
        "rawPredict" | "streamRawPredict" => prefix.strip_prefix("/publishers/anthropic/models/"),
        _ => None,
    };
    model.is_some_and(|id| {
        !id.is_empty() && !id.contains('/') && !crate::providers::encoded_separator(id)
    })
}

#[cfg(test)]
#[path = "../../../../../tests/unit-rust/src/vertex_auth.rs"]
mod tests;

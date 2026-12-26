//! A remote gateway has one origin, including when mounted under a prefix.
use super::{Conversation, ProviderError, ProviderKey, ProviderSettings};
use crate::catalog::{FetchError, Outbound};
use reqwest::{
    Request, Response, Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};

const SUFFIXES: &[&str] = &[
    "/v1/messages/count_tokens",
    "/v1/messages",
    "/v1/chat/completions",
    "/v1/responses",
    "/v1/systemone",
    "/v1/embeddings",
    "/v1/rerank",
    "/v1/audio/transcriptions",
    "/v1/audio/translations",
    "/v1/images/generations",
    "/v1/images/edits",
    "/v1/videos",
    "/v1/models",
    "/v1beta/models",
    "/v1beta",
    "/v1",
];
const FLAGS: [&str; 4] = [
    "x-magpie-drawers",
    "x-magpie-videomakers",
    "x-magpie-prices",
    "x-magpie-deciders",
];

impl ProviderSettings {
    pub fn is_remote(&self) -> bool {
        self.preset.as_deref() == Some("remote-magpie")
    }
    pub(super) fn normalize_remote(&mut self) -> Result<(), ProviderError> {
        let ep = &mut self.endpoints;
        let first = [
            &ep.chat,
            &ep.responses,
            &ep.anthropic,
            &self.decide,
            &ep.gemini,
        ]
        .into_iter()
        .flatten()
        .map(|s| s.trim().trim_end_matches('/'))
        .find(|s| !s.is_empty())
        .ok_or(ProviderError::Endpoint)?;
        let root = SUFFIXES
            .iter()
            .find_map(|s| first.strip_suffix(s))
            .unwrap_or(first);
        let root = if root.contains("://") {
            root.to_owned()
        } else {
            format!("http://{root}")
        };
        let mut checked = Some(root.clone());
        super::config::normalize_base(&mut checked, None, None)?;
        ep.chat = Some(format!("{root}/v1"));
        ep.responses.clone_from(&ep.chat);
        self.decide.clone_from(&ep.chat);
        ep.anthropic = Some(root.clone());
        if ep.gemini.is_some() {
            ep.gemini = Some(format!("{root}/v1beta"));
        }
        Ok(())
    }
    pub(crate) fn check_remote(&self, at: &Url) -> Result<(), FetchError> {
        let chat = self.endpoints.chat.as_deref().ok_or(FetchError::Invalid)?;
        let base = Url::parse(chat).map_err(|_| FetchError::Invalid)?;
        if !self.is_remote()
            || !matches!(at.scheme(), "http" | "https")
            || base.origin() != at.origin()
            || !at.username().is_empty()
            || at.password().is_some()
            || at.fragment().is_some()
        {
            return Err(FetchError::Denied);
        }
        Ok(())
    }
    /// Prepare a peer request for a host-managed transport with a header deadline.
    pub fn prepare_remote(
        &self,
        request: &mut Request,
        key: Option<&ProviderKey>,
        ids: Conversation<'_>,
    ) -> Result<(), FetchError> {
        self.check_remote(request.url())?;
        remote_headers(
            request.headers_mut(),
            key.map_or("", ProviderKey::secret),
            &self.request_headers(ids),
            false,
        )
    }
    /// Send an already translated request. The key is attached only after the
    /// final destination check, on a client that cannot follow redirects.
    pub async fn send_remote(
        &self,
        http: &dyn Outbound,
        key: Option<&ProviderKey>,
        mut request: Request,
        ids: Conversation<'_>,
    ) -> Result<Response, FetchError> {
        self.check_remote(request.url())?;
        let client = http
            .for_request(
                request.url(),
                key.map_or(self.proxy.as_deref(), |k| self.proxy_for(k)),
            )
            .await?
            .into_client();
        self.prepare_remote(&mut request, key, ids)?;
        client
            .execute(request)
            .await
            .map_err(|_| FetchError::Network)
    }
}

pub(crate) fn remote_headers(
    headers: &mut HeaderMap,
    key: &str,
    extra: &std::collections::BTreeMap<String, String>,
    list: bool,
) -> Result<(), FetchError> {
    for name in [
        "host",
        "authorization",
        "proxy-authorization",
        "x-api-key",
        "content-length",
        "transfer-encoding",
        "connection",
        "upgrade",
    ] {
        headers.remove(name);
    }
    let mut put = |name: &str, value: &str| {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| FetchError::Invalid)?;
        let mut value = HeaderValue::from_str(value).map_err(|_| FetchError::Invalid)?;
        value.set_sensitive(true);
        headers.insert(name, value);
        Ok::<_, FetchError>(())
    };
    if !key.is_empty() {
        put("authorization", &format!("Bearer {key}"))?;
        put("x-api-key", key)?;
    }
    for (k, v) in extra {
        if !protected_header(k) {
            put(k, v)?;
        }
    }
    if list {
        for name in FLAGS {
            put(name, "1")?;
        }
    }
    Ok(())
}

pub(super) fn protected_header(k: &str) -> bool {
    matches!(
        k.to_ascii_lowercase().as_str(),
        "host"
            | "proxy-authorization"
            | "x-api-key"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "upgrade"
    )
}

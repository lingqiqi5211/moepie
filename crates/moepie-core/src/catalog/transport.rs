//! Background HTTP only. A caller supplies the same URL policy and proxy
//! selection as its other requests. Only vendor list pages may follow a move
//! within the original origin. The client itself never follows redirects.
use super::{
    Model,
    page::{Format, Page},
};
use crate::providers::ProviderTls;
use reqwest::{
    ClientBuilder, Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};
use thiserror::Error;
use tokio::time::timeout;

#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum FetchError {
    #[error("invalid model list URL or headers")]
    Invalid,
    #[error("model list request denied by outbound policy")]
    Denied,
    #[error("model list request failed")]
    Network,
    #[error("model list request timed out")]
    Timeout,
    #[error("model list returned HTTP {0}")]
    Status(u16),
    #[error("invalid model list")]
    Malformed,
    #[error(
        "OpenRouter's Anthropic endpoint lists unsupported anthropic/ aliases. Use the Chat endpoint https://openrouter.ai/api/v1"
    )]
    OpenRouterNamespace,
    #[error("no models listed")]
    Empty,
    #[error("model list exceeds the size limit")]
    TooLarge,
    #[error("incomplete model list pagination")]
    Pagination,
    #[error("invalid or inaccessible catalog cache")]
    Cache,
    #[error("a refresh for this provider is already running")]
    Busy,
    #[error("provider settings changed during refresh")]
    Conflict,
}

/// Asynchronous destination policy, including bounded DNS lookups where needed.
pub type ClientFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<DirectClient, FetchError>> + Send + 'a>,
>;

/// Authorize this destination and supply a client with DNS and proxy policy
/// already applied. No implicit client is available for user-supplied URLs.
pub trait Outbound: Send + Sync {
    fn client(&self, url: &Url, proxy: Option<&str>) -> Result<ClientBuilder, FetchError>;

    /// A transport must explicitly allow same-origin redirects for vendor lists.
    fn allows_list_redirects(&self) -> bool {
        false
    }

    /// Authorize every destination, even on a pool hit. Implementations may
    /// share connections but must never redirect a credential-bearing request.
    fn shared(&self, url: &Url, proxy: Option<&str>) -> Result<DirectClient, FetchError> {
        DirectClient::build(self.client(url, proxy)?)
    }

    /// WebSocket Upgrade needs HTTP/1.1 at TLS negotiation, before any headers.
    fn for_upgrade<'a>(&'a self, url: &'a Url, proxy: Option<&'a str>) -> ClientFuture<'a> {
        Box::pin(async move { DirectClient::build(self.client(url, proxy)?.http1_only()) })
    }

    fn for_request<'a>(&'a self, url: &'a Url, proxy: Option<&'a str>) -> ClientFuture<'a> {
        Box::pin(async move { self.shared(url, proxy) })
    }

    /// One authorized exchange. A caller cannot reuse an unchecked client
    /// against a different origin. Implementations default to verification.
    fn execute_for<'a>(
        &'a self,
        request: reqwest::Request,
        proxy: Option<&'a str>,
        _tls: ProviderTls<'a>,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<reqwest::Response, FetchError>> + Send + 'a>>
    {
        Box::pin(async move {
            self.for_request(request.url(), proxy)
                .await?
                .into_client()
                .execute(request)
                .await
                .map_err(|_| FetchError::Network)
        })
    }
}

/// Resolve a vendor redirect relative to the current hop, but pin the origin
/// to the first request. Return no URL on refusal so errors carry only status.
pub fn same_origin_redirect(
    first: &Url,
    current: &Url,
    response: &reqwest::Response,
    hops: usize,
) -> Option<Url> {
    if hops >= 9 || !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)?
        .to_str()
        .ok()?
        .trim();
    if location.is_empty() {
        return None;
    }
    let mut target = current.join(location).ok()?;
    if !matches!(target.scheme(), "http" | "https")
        || target.origin() != first.origin()
        || !target.username().is_empty()
        || target.password().is_some()
    {
        return None;
    }
    target.set_fragment(None);
    Some(target)
}

/// The only constructor pins the redirect policy after caller configuration.
#[derive(Clone)]
pub struct DirectClient(reqwest::Client);

impl DirectClient {
    pub fn build(builder: ClientBuilder) -> Result<Self, FetchError> {
        builder
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map(Self)
            .map_err(|_| FetchError::Network)
    }

    pub fn into_client(self) -> reqwest::Client {
        self.0
    }
}
pub struct Fetcher<'a> {
    pub(super) http: &'a dyn Outbound,
    pub(super) deadline: Duration,
}
impl<'a> Fetcher<'a> {
    pub fn new(http: &'a dyn Outbound) -> Self {
        Self {
            http,
            deadline: Duration::from_secs(8),
        }
    }
    pub fn with_timeout(mut self, duration: Duration) -> Self {
        self.deadline = duration;
        self
    }
}
pub(super) fn url(at: &str) -> Result<Url, FetchError> {
    let url = Url::parse(at).map_err(|_| FetchError::Invalid)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(FetchError::Invalid);
    }
    Ok(url)
}
fn refused(body: &[u8]) -> bool {
    let msg = String::from_utf8_lossy(body).to_ascii_lowercase();
    msg.contains("authorization")
        && msg.contains("x-api-key")
        && [
            "同时",
            "并存",
            "共存",
            "只能使用一个",
            "只能选择一个",
            "只能有一个",
            "cannot both",
            "can't both",
            "can not both",
            "cannot be both",
            "not both",
            "together",
            "at the same time",
            "simultaneous",
            "mutually exclusive",
            "only one of",
            "only one auth",
            "only one header",
            "both present",
            "both be present",
            "both provided",
            "both be provided",
        ]
        .iter()
        .any(|s| msg.contains(s))
}
pub(super) struct Request<'a> {
    pub secret: &'a str,
    pub proxy: Option<&'a str>,
    pub tls: ProviderTls<'a>,
    pub extra: BTreeMap<String, String>,
    pub only: String,
    pub learned: Option<String>,
    pub learn: bool,
}
impl Request<'_> {
    pub(super) fn headers(
        &self,
        format: Format,
        anthropic: bool,
        only: &str,
    ) -> Result<HeaderMap, FetchError> {
        let mut h = HeaderMap::new();
        let mut put = |k: &str, v: &str| -> Result<(), FetchError> {
            let name = HeaderName::from_bytes(k.as_bytes()).map_err(|_| FetchError::Invalid)?;
            let mut value = HeaderValue::from_str(v).map_err(|_| FetchError::Invalid)?;
            value.set_sensitive(true);
            h.insert(name, value);
            Ok(())
        };
        put("accept", "application/json")?;
        put("user-agent", "magpie")?;
        if anthropic {
            put("anthropic-version", "2023-06-01")?;
        }
        match format {
            Format::Cline => {
                for (k, v) in [
                    ("http-referer", "https://cline.bot"),
                    ("x-title", "Cline"),
                    ("x-is-multiroot", "false"),
                    ("x-client-type", "cline-desktop"),
                    ("x-client-version", "3.5.54"),
                    ("user-agent", "Cline/3.5.54"),
                ] {
                    put(k, v)?;
                }
                return Ok(h);
            }
            Format::Remote => {
                crate::providers::remote::remote_headers(&mut h, self.secret, &self.extra, true)?;
                return Ok(h);
            }
            Format::Public => return Ok(h),
            Format::Kilo => {
                for (k, v) in [
                    ("http-referer", "https://kilocode.ai"),
                    ("x-title", "Kilo Code"),
                    ("user-agent", "Kilo-Code/7.8.3"),
                    ("x-kilocode-editorname", "Kilo CLI 7.8.3"),
                ] {
                    put(k, v)?;
                }
            }
            _ => {}
        }
        if !self.secret.is_empty() {
            match format {
                Format::Gemini => put("x-goog-api-key", self.secret)?,
                Format::Azure => put("api-key", self.secret)?,
                _ => {
                    if only != "x-api-key" {
                        put("authorization", &format!("Bearer {}", self.secret))?;
                    }
                    if only != "bearer"
                        && !matches!(format, Format::Kilo | Format::Jev | Format::Decisions)
                    {
                        put("x-api-key", self.secret)?;
                    }
                }
            }
        }
        for (k, v) in &self.extra {
            put(k, v)?;
        }
        Ok(h)
    }
}
struct ListPage {
    at: Url,
    format: Format,
    anthropic: bool,
    limit: usize,
}

impl Fetcher<'_> {
    pub(super) async fn get(
        &self,
        at: &Url,
        proxy: Option<&str>,
        headers: HeaderMap,
        max: usize,
    ) -> Result<(u16, Vec<u8>), FetchError> {
        let mut request = reqwest::Request::new(reqwest::Method::GET, at.clone());
        *request.headers_mut() = headers;
        let response = self
            .http
            .execute_for(request, proxy, ProviderTls::default())
            .await?;
        Self::read(response, max).await
    }

    async fn get_page(
        &self,
        req: &Request<'_>,
        page: &ListPage,
        only: &str,
    ) -> Result<(u16, Vec<u8>), FetchError> {
        let follow = self.http.allows_list_redirects()
            && match page.format {
                Format::Remote | Format::Public => false,
                Format::Standard
                | Format::Gemini
                | Format::Azure
                | Format::Kilo
                | Format::Cline
                | Format::Jev
                | Format::Decisions => true,
            };
        let headers = req.headers(page.format, page.anthropic, only)?;
        let mut at = page.at.clone();
        let mut hops = 0;
        loop {
            let mut request = reqwest::Request::new(reqwest::Method::GET, at.clone());
            *request.headers_mut() = headers.clone();
            let response = self.http.execute_for(request, req.proxy, req.tls).await?;
            if !response.status().is_redirection() {
                return Self::read(response, page.limit).await;
            }
            if !follow {
                return Err(FetchError::Status(response.status().as_u16()));
            }
            at = same_origin_redirect(&page.at, &at, &response, hops)
                .ok_or(FetchError::Status(response.status().as_u16()))?;
            hops += 1;
        }
    }

    async fn read(
        mut response: reqwest::Response,
        max: usize,
    ) -> Result<(u16, Vec<u8>), FetchError> {
        let status = response.status().as_u16();
        if response
            .content_length()
            .is_some_and(|len| len > max as u64)
        {
            return Err(FetchError::TooLarge);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| FetchError::Network)? {
            if chunk.len() > max - bytes.len() {
                return Err(FetchError::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((status, bytes))
    }
    pub(super) async fn pages(
        &self,
        req: &mut Request<'_>,
        at: &str,
        anthropic: bool,
        format: Format,
    ) -> Result<Vec<Model>, FetchError> {
        let until = if format == Format::Kilo {
            Duration::from_secs(10)
        } else {
            self.deadline
        };
        timeout(until, self.walk(req, url(at)?, anthropic, format))
            .await
            .map_err(|_| FetchError::Timeout)?
    }
    async fn walk(
        &self,
        req: &mut Request<'_>,
        base: Url,
        anthropic: bool,
        format: Format,
    ) -> Result<Vec<Model>, FetchError> {
        let mut out = vec![];
        let mut seen = HashSet::new();
        let mut cursor = String::new();
        let max = match format {
            Format::Jev | Format::Decisions => 1 << 20,
            Format::Cline => 4 << 20,
            Format::Public => 16 << 20,
            _ => 8 << 20,
        };
        let mut remaining = 64 << 20;
        for _ in 0..20 {
            let mut at = base.clone();
            if format == Format::Gemini {
                at.query_pairs_mut().append_pair("pageSize", "1000");
                if !cursor.is_empty() {
                    at.query_pairs_mut().append_pair("pageToken", &cursor);
                }
            } else if !cursor.is_empty() {
                let keep: Vec<_> = base
                    .query_pairs()
                    .filter(|(k, _)| !matches!(&**k, "limit" | "after_id"))
                    .collect();
                at.set_query(None);
                at.query_pairs_mut()
                    .extend_pairs(keep)
                    .append_pair("after_id", &cursor)
                    .append_pair("limit", "1000");
            }
            let only = if anthropic {
                req.learned.as_deref().unwrap_or(&req.only)
            } else {
                ""
            };
            let page = ListPage {
                at,
                format,
                anthropic,
                limit: max.min(remaining),
            };
            let mut result = self.get_page(req, &page, only).await?;
            let mut learned = None;
            if anthropic
                && req.learn
                && only.is_empty()
                && !req.secret.is_empty()
                && result.0 == 401
                && refused(&result.1)
            {
                for choice in ["x-api-key", "bearer"] {
                    result = self.get_page(req, &page, choice).await?;
                    if !matches!(result.0, 401 | 403) {
                        learned = Some(choice.to_owned());
                        break;
                    }
                }
            }
            if result.0 != 200 {
                return Err(FetchError::Status(result.0));
            }
            remaining -= result.1.len();
            let page = Page::decode(&result.1, format, req.secret.is_empty())?;
            if learned.is_some() {
                req.learned = learned;
            }
            out.extend(page.models);
            let Some(next) = page.next else {
                return if out.is_empty() {
                    Err(FetchError::Empty)
                } else {
                    Ok(out)
                };
            };
            if next.is_empty() || !seen.insert(next.clone()) {
                return Err(FetchError::Pagination);
            }
            cursor = next;
        }
        Err(FetchError::Pagination)
    }
}

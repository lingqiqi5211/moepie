//! Bun archives and official checksums use unsigned GETs. A release site may
//! redirect to its own asset host. Registry and API requests have no such grant.
use super::{Duration, Runtime, io};
use reqwest::{
    Response, StatusCode,
    header::{HeaderMap, LOCATION},
};
use tokio::time::Instant;
use url::Url;

pub(super) enum Site {
    Official,
    Mirror,
}

fn rejected() -> io::Error {
    io::Error::other("unexpected Bun release redirect")
}

fn destination(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn redirect(url: &Url, headers: &HeaderMap, assets: &str) -> io::Result<Url> {
    let mut locations = headers.get_all(LOCATION).iter();
    let next = locations
        .next()
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.trim().is_empty())
        .and_then(|value| url.join(value).ok())
        .filter(destination)
        .ok_or_else(rejected)?;
    if locations.next().is_some()
        || next == *url
        || next.scheme() != url.scheme()
        || (next.origin() != url.origin() && next.origin().ascii_serialization() != assets)
    {
        return Err(rejected());
    }
    Ok(next)
}

impl Runtime {
    pub(super) async fn release_response(&self, site: Site, suffix: &str) -> io::Result<Response> {
        let sources = &self.sources;
        let (base, assets) = match site {
            Site::Official => (&sources.release, &sources.release_assets),
            Site::Mirror => (&sources.mirror, &sources.mirror_assets),
        };
        let mut url = Url::parse(&format!("{base}{suffix}"))
            .ok()
            .filter(destination)
            .ok_or(io::ErrorKind::InvalidInput)?;
        let deadline = Instant::now() + Duration::from_secs(120);
        // Match the previous client's ten-request limit. Redirects spend the
        // same time budget as the final response body.
        for _ in 0..10 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let response = self
                .client
                .get(url.clone())
                .timeout(remaining)
                .send()
                .await
                .map_err(|_| io::Error::other("Bun release unavailable"))?;
            if response.url() != &url {
                return Err(rejected());
            }
            let status = response.status();
            if status == StatusCode::OK {
                return Ok(response);
            }
            if !matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
                return Err(io::Error::other(format!("Bun release returned {status}")));
            }
            url = redirect(&url, response.headers(), assets)?;
        }
        Err(rejected())
    }
}

//! Only the header wait has a deadline. A quiet body can outlive it.
use crate::{ErrorDetail, Gateway, diagnostics};
use axum::{
    body::Bytes,
    http::{HeaderValue, StatusCode},
};
use moepie_core::providers::Provider;
use reqwest::Response;
use std::time::Duration;

// The builder already owns the selected URL, fresh headers and client.
pub(super) enum Backend {
    Plugin(Box<crate::plugins::Attempt>),
    Account(crate::codex::dispatch::Attempt),
    Claude(crate::claude_bridge::Attempt),
    Http(reqwest::RequestBuilder, crate::vendor::Transport),
}
#[derive(Debug)]
pub(super) enum SendError {
    Full,
    Blocked,
    Timeout,
    Transport,
    Connect,
    Proxy,
    ClaudeInteractiveUnavailable(&'static str),
    ClaudeFull,
    Refusal(StatusCode, Box<ErrorDetail>, Option<HeaderValue>),
}
pub(super) struct Dispatch<'a> {
    pub peer: Option<crate::run::peer::Peer<'a>>,
    pub health: &'a crate::run::offline::Health,
    pub network: Option<&'a dyn crate::live::Network>,
    pub proxy: Option<&'a str>,
    pub tls: moepie_core::providers::ProviderTls<'a>,
    pub deadline: tokio::time::Instant,
    pub permit: Option<(&'a moepie_core::routes::admission::Permit, &'a str, &'a str)>,
}
impl Dispatch<'_> {
    pub async fn execute(
        &self,
        client: &reqwest::Client,
        request: reqwest::Request,
        envelope: Option<moepie_protocol::quirks::Envelope>,
    ) -> Result<Response, SendError> {
        self.execute_with(client, request, envelope, false).await
    }

    pub async fn execute_fixed(
        &self,
        client: &reqwest::Client,
        request: reqwest::Request,
    ) -> Result<Response, SendError> {
        self.execute_with(client, request, None, true).await
    }

    async fn execute_with(
        &self,
        client: &reqwest::Client,
        request: reqwest::Request,
        envelope: Option<moepie_protocol::quirks::Envelope>,
        fixed: bool,
    ) -> Result<Response, SendError> {
        use crate::live::NetworkError;
        if let Some((permit, id, who)) = self.permit {
            permit
                .charge(id, who)
                .await
                .map_err(|_| SendError::Transport)?;
        }
        let r = if let Some(pool) = self.network {
            let outbound = if fixed {
                pool.send_fixed(request, self.proxy, self.deadline)
            } else {
                pool.send_for(request, self.proxy, self.tls, self.deadline)
            };
            match outbound.await {
                Ok(r) => r,
                Err(NetworkError::Connect) => return Err(SendError::Connect),
                Err(NetworkError::Proxy) => return Err(SendError::Proxy),
                Err(NetworkError::Timeout) => return Err(SendError::Timeout),
                Err(NetworkError::Redirect(_)) if fixed => return Err(SendError::Blocked),
                Err(NetworkError::Redirect(code)) => axum::http::Response::builder()
                    .status(code)
                    .body(reqwest::Body::default())
                    .unwrap()
                    .into(),
                Err(_) => return Err(SendError::Transport),
            }
        } else if fixed {
            return Err(SendError::Transport);
        } else {
            match tokio::time::timeout_at(self.deadline, client.execute(request)).await {
                Ok(Ok(r)) => r,
                // This client is direct. A DNS or TLS timeout also reports
                // is_timeout(), but the connection was never established.
                Ok(Err(e)) if e.is_connect() => return Err(SendError::Connect),
                Ok(Err(e)) if !e.is_timeout() => return Err(SendError::Transport),
                _ => return Err(SendError::Timeout),
            }
        };
        let r = silence_limit(r);
        match envelope {
            Some(e) => normalize(r, e).await,
            None => Ok(r),
        }
    }
}
pub(crate) fn silence_limit(mut r: Response) -> Response {
    use futures_util::StreamExt;
    let mut reply = axum::http::Response::new(reqwest::Body::default());
    *reply.status_mut() = r.status();
    *reply.headers_mut() = std::mem::take(r.headers_mut());
    let chunks = futures_util::stream::try_unfold(r.bytes_stream(), |mut source| async move {
        let part = tokio::time::timeout(Duration::from_secs(30 * 60), source.next())
            .await
            .map_err(std::io::Error::other)?;
        Ok::<_, std::io::Error>(
            part.transpose()
                .map_err(std::io::Error::other)?
                .map(|b| (b, source)),
        )
    });
    *reply.body_mut() = reqwest::Body::wrap_stream(chunks);
    reply.into()
}

async fn normalize(
    mut response: Response,
    e: moepie_protocol::quirks::Envelope,
) -> Result<Response, SendError> {
    use axum::http::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE};
    use futures_util::{StreamExt, stream};
    let headers = response.headers();
    let mime = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let status = response.status().as_u16();
    let Some(limit) = e.limit(status, mime) else {
        return Ok(response);
    };
    if headers.contains_key(CONTENT_ENCODING)
        || response.content_length().is_some_and(|n| n > limit as u64)
    {
        return Ok(response);
    }
    let mut buf = Vec::new();
    let mut replay = axum::http::Response::new(reqwest::Body::default());
    *replay.status_mut() = response.status();
    *replay.headers_mut() = std::mem::take(response.headers_mut());
    while let Some(bytes) = response.chunk().await.map_err(|_| SendError::Transport)? {
        if bytes.len() > limit - buf.len() {
            let prefix = stream::iter([Ok(Bytes::from(buf)), Ok(bytes)]);
            *replay.body_mut() = reqwest::Body::wrap_stream(prefix.chain(response.bytes_stream()));
            return Ok(replay.into());
        }
        buf.extend_from_slice(&bytes);
    }
    if let Some((code, body)) = e.unwrap(status, &buf) {
        *replay.status_mut() = StatusCode::from_u16(code).expect("wire status");
        replay.headers_mut().remove(CONTENT_LENGTH);
        buf = body;
    }
    *replay.body_mut() = buf.into();
    Ok(replay.into())
}

#[cfg(test)]
#[path = "../../../tests/unit-rust/src/private/envelope.rs"]
mod tests;

pub(crate) fn set_betas(req: &mut reqwest::Request, lines: &[String]) -> Result<(), SendError> {
    req.headers_mut().remove("anthropic-beta");
    if !lines.is_empty() {
        let value = HeaderValue::from_str(&lines.join(",")).map_err(|_| SendError::Transport)?;
        req.headers_mut().insert("anthropic-beta", value);
    }
    Ok(())
}

impl Backend {
    pub fn url(&self) -> reqwest::Url {
        let builder = match self {
            Self::Plugin(a) => return a.request.url().clone(),
            Self::Account(a) => return a.url().clone(),
            Self::Claude(_) => return crate::claude_bridge::endpoint(),
            Self::Http(builder, _) => builder,
        };
        builder
            .try_clone()
            .expect("buffered")
            .build()
            .expect("validated endpoint")
            .url()
            .clone()
    }
    /// DeepSeek serves prefix completions beside the versioned API root.
    pub fn prefix_api(&mut self) {
        let Self::Http(builder, _) = self else { return };
        let (client, request) = builder.try_clone().expect("buffered").build_split();
        let mut req = request.expect("validated endpoint");
        let path = req.url().path();
        if let Some(root) = path.strip_suffix("/chat/completions")
            && !root.ends_with("/beta")
        {
            let path = format!("{}/beta/chat/completions", root.trim_end_matches("/v1"));
            req.url_mut().set_path(&path);
            *builder = reqwest::RequestBuilder::from_parts(client, req);
        }
    }
    pub fn betas(&self, wire: moepie_protocol::Protocol) -> Vec<String> {
        if wire != moepie_protocol::Protocol::Messages {
            return vec![];
        }
        let req;
        let headers = match self {
            Self::Plugin(a) => a.request.headers(),
            Self::Account(crate::codex::dispatch::Attempt::Http(r)) => r.headers(),
            Self::Account(_) | Self::Claude(_) => return vec![],
            Self::Http(request, _) => {
                req = request
                    .try_clone()
                    .expect("buffered")
                    .build()
                    .expect("validated endpoint");
                req.headers()
            }
        };
        headers
            .get_all("anthropic-beta")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .map(|s| s.trim().to_owned())
            .collect()
    }
    pub async fn send(
        &self,
        context: (&Gateway, &Dispatch<'_>),
        provider: &Provider,
        payload: (Bytes, Option<Bytes>),
        betas: Option<&[String]>,
    ) -> Result<Response, SendError> {
        // Only a routed attempt is evidence of connectivity. The raw HTTP
        // transport also carries direct Codex relays and model listings.
        self.forward(context, provider, payload, betas)
            .await
            .inspect(|_| context.1.health.heard())
    }
    async fn forward(
        &self,
        context: (&Gateway, &Dispatch<'_>),
        provider: &Provider,
        (body, delta): (Bytes, Option<Bytes>),
        betas: Option<&[String]>,
    ) -> Result<Response, SendError> {
        let (g, dispatch) = context;
        let (builder, transport) = match self {
            Self::Plugin(a) => return a.send(g, dispatch, body, betas).await,
            Self::Account(a) => return a.send(g, dispatch, body, betas).await,
            Self::Claude(a) => return a.send(dispatch, body).await,
            Self::Http(builder, transport) => (builder, transport),
        };
        let mut request = builder.try_clone().expect("buffered");
        if let Some(lines) = betas {
            let (client, req) = request.build_split();
            let mut req = req.map_err(|_| SendError::Transport)?;
            set_betas(&mut req, lines)?;
            request = reqwest::RequestBuilder::from_parts(client, req);
        }
        if let Some(delta) = delta {
            let attempt = request.try_clone().expect("no body yet").body(delta);
            let upstream = g
                .listener
                .learned
                .prepared(&provider.id, attempt, transport, dispatch)
                .await?;
            if !matches!(upstream.status().as_u16(), 400 | 404 | 422) {
                return Ok(upstream);
            }
            if let Some(refusal) = diagnostics::previous(upstream, provider).await {
                return Err(refusal);
            }
        }
        g.listener
            .learned
            .prepared(&provider.id, request.body(body), transport, dispatch)
            .await
    }
}

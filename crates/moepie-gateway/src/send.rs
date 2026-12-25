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
    Http(reqwest::RequestBuilder, crate::vendor::Transport),
}
#[derive(Debug)]
pub(super) enum SendError {
    Timeout,
    Transport,
    Refusal(StatusCode, Box<ErrorDetail>, Option<HeaderValue>),
}
pub(super) async fn execute(
    client: &reqwest::Client,
    request: reqwest::Request,
    envelope: Option<moepie_protocol::quirks::Envelope>,
) -> Result<Response, SendError> {
    match tokio::time::timeout(Duration::from_secs(600), client.execute(request)).await {
        Ok(Ok(r)) => match envelope {
            Some(e) => normalize(r, e).await,
            None => Ok(r),
        },
        Ok(Err(e)) if !e.is_timeout() => Err(SendError::Transport),
        _ => Err(SendError::Timeout),
    }
}

// Preserve the inspected prefix on overflow, including the rest of the
// chunk crossing the limit. SSE and encoded bodies never enter this path.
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

impl Backend {
    pub async fn send(
        self,
        g: &Gateway,
        provider: &Provider,
        body: Bytes,
        delta: Option<Bytes>,
    ) -> Result<Response, SendError> {
        let Self::Http(request, transport) = self;
        if let Some(delta) = delta {
            let attempt = request.try_clone().expect("no body yet").body(delta);
            let upstream = g
                .listener
                .learned
                .prepared(&provider.id, attempt, &transport)
                .await?;
            if !matches!(upstream.status().as_u16(), 400 | 404 | 422) {
                return Ok(upstream);
            }
            if let Some(refusal) = diagnostics::previous(upstream, provider.key()).await {
                return Err(refusal);
            }
        }
        g.listener
            .learned
            .prepared(&provider.id, request.body(body), &transport)
            .await
    }
}

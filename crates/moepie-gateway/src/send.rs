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
) -> Result<Response, SendError> {
    match tokio::time::timeout(Duration::from_secs(600), client.execute(request)).await {
        Ok(Ok(r)) => Ok(r),
        Ok(Err(e)) if !e.is_timeout() => Err(SendError::Transport),
        _ => Err(SendError::Timeout),
    }
}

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

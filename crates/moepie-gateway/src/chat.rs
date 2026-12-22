use std::{io, time::Duration};

use axum::{
    body::{Body, Bytes},
    extract::{State, rejection::BytesRejection},
    http::{
        StatusCode,
        header::{ACCEPT, CACHE_CONTROL, CONTENT_TYPE},
    },
    response::Response,
};
use futures_util::stream;
use moepie_protocol::chat::{Reply, Request};

use crate::{Gateway, GatewayError, error};

/// The gateway reads this subset. Provider-specific fields and tool arguments
/// travel in the original request bytes, without serializing this projection.
#[derive(serde::Serialize, utoipa::ToSchema)]
struct ChatRequest {
    model: String,
    messages: Option<Vec<serde_json::Value>>,
    stream: Option<bool>,
}

#[utoipa::path(post, path = "/v1/chat/completions", operation_id = "chat",
    request_body = ChatRequest,
    responses(
        (status = 200, description = "Chat completion or incrementally forwarded events",
            content((Object = "application/json"), (String = "text/event-stream"))),
        (status = 400, description = "Invalid request", body = GatewayError,
            headers(("Retry-After" = String, description = "Provider delay in seconds or HTTP date"))),
        (status = 403, description = "Local access required", body = GatewayError),
        (status = 404, description = "Unknown model", body = GatewayError),
        (status = 413, description = "Request exceeds 16 MiB", body = GatewayError),
        (status = 415, description = "Expected a single application/json Content-Type", body = GatewayError),
        (status = 429, description = "Provider rate limit", body = GatewayError,
            headers(("Retry-After" = String, description = "Provider delay in seconds or HTTP date"))),
        (status = 502, description = "Bad upstream reply", body = GatewayError),
        (status = 504, description = "Provider timed out", body = GatewayError),
        (status = "default", description = "Upstream error", body = GatewayError,
            headers(("Retry-After" = String, description = "Provider delay in seconds or HTTP date")))
    )
)]
pub(super) async fn forward(
    State(g): State<Gateway>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let body = match body {
        Ok(body) => body,
        Err(e) => return error(e.status(), "cannot read Chat request body"),
    };
    let Some(input) = Request::parse(&body) else {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid Chat request or missing model",
        );
    };
    let Some(model) = g.catalog.resolve(&input.model) else {
        return error(StatusCode::NOT_FOUND, "unknown model, see /v1/models");
    };

    // Construct a fresh request. Neither gateway credentials nor auxiliary
    // headers (cookies, working directories, proxy data) belong at the vendor.
    let mut request = g
        .client
        .post(model.provider.endpoint.clone())
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/event-stream")
        .body(input.upstream(&model.upstream));
    if let Some(key) = model.provider.key() {
        request = request.bearer_auth(key);
    }
    // 0.1.17's upstreamHeaderWait applies before the response starts. A
    // provider may be silent much longer while producing the next body chunk.
    let upstream = match tokio::time::timeout(Duration::from_secs(600), request.send()).await {
        Ok(Ok(response)) => response,
        Ok(Err(e)) if !e.is_timeout() => {
            return error(StatusCode::BAD_GATEWAY, "cannot reach provider");
        }
        _ => return error(StatusCode::GATEWAY_TIMEOUT, "provider timed out"),
    };
    let status = upstream.status();
    if status.is_client_error() || status.is_server_error() {
        return crate::diagnostics::rejected(upstream, model.provider.key()).await;
    }
    if !status.is_success() {
        return error(StatusCode::BAD_GATEWAY, "unexpected provider status");
    }
    let mime = upstream
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .unwrap_or_default()
        .trim();
    let sse = mime.eq_ignore_ascii_case("text/event-stream");
    if !sse && !mime.eq_ignore_ascii_case("application/json") {
        return error(
            StatusCode::BAD_GATEWAY,
            "expected a JSON or event-stream reply",
        );
    }
    let mut reply = Response::builder().status(status);
    if sse {
        reply = reply
            .header(CONTENT_TYPE, "text/event-stream")
            .header(CACHE_CONTROL, "no-cache");
    } else {
        reply = reply.header(CONTENT_TYPE, "application/json");
    }
    reply
        .body(relay(upstream, Reply::new(&input.model, sse)))
        .expect("static reply headers")
}

// The response body owns the upstream connection. Backpressure and client
// cancellation propagate without a detached forwarding task or an event queue.
fn relay(response: reqwest::Response, rewrite: Reply) -> Body {
    let chunks = stream::try_unfold(Some((response, rewrite)), |state| async move {
        let Some((mut response, mut rewrite)) = state else {
            return Ok::<_, io::Error>(None);
        };
        while let Some(bytes) = response
            .chunk()
            .await
            .map_err(|_| io::Error::other("provider stream interrupted"))?
        {
            let out = rewrite.push(&bytes);
            if !out.is_empty() {
                return Ok(Some((out, Some((response, rewrite)))));
            }
        }
        let tail = rewrite.finish();
        Ok((!tail.is_empty()).then_some((tail, None)))
    });
    Body::from_stream(chunks)
}

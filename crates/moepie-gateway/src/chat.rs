use std::{io, time::Duration};

use axum::{
    body::{Body, Bytes},
    extract::{State, rejection::BytesRejection},
    http::{
        StatusCode,
        header::{ACCEPT, CACHE_CONTROL, CONTENT_TYPE},
    },
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, stream};
use moepie_protocol::{
    Protocol,
    chat::{Reply, Request},
    request,
};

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
        (status = 415, description = "Unsupported or repeated Content-Type. Browser requests require application/json", body = GatewayError),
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
    infer(g, body, Protocol::Chat).await
}

#[derive(serde::Serialize, utoipa::ToSchema)]
struct ResponsesRequest {
    model: String,
    input: serde_json::Value,
    instructions: Option<String>,
    stream: Option<bool>,
}

#[utoipa::path(post, path = "/v1/responses", operation_id = "responses",
    request_body = ResponsesRequest,
    responses(
        (status = 200, description = "Response or incremental Responses events",
            content((Object = "application/json"), (String = "text/event-stream"))),
        (status = 400, description = "Invalid request", body = GatewayError),
        (status = 403, description = "Local access required", body = GatewayError),
        (status = 404, description = "Unknown model", body = GatewayError),
        (status = 413, description = "Request exceeds 16 MiB", body = GatewayError),
        (status = 415, description = "Unsupported or repeated Content-Type", body = GatewayError),
        (status = 429, description = "Provider rate limit", body = GatewayError,
            headers(("Retry-After" = String, description = "Provider delay in seconds or HTTP date"))),
        (status = 502, description = "Bad upstream reply", body = GatewayError),
        (status = 504, description = "Provider timed out", body = GatewayError),
        (status = "default", description = "Upstream error", body = GatewayError,
            headers(("Retry-After" = String, description = "Provider delay in seconds or HTTP date")))
    )
)]
pub(super) async fn responses(
    State(g): State<Gateway>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    infer(g, body, Protocol::Responses).await
}

pub(super) async fn post_only() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(axum::http::header::ALLOW, "POST")],
    )
        .into_response()
}

async fn infer(g: Gateway, body: Result<Bytes, BytesRejection>, client: Protocol) -> Response {
    let body = match body {
        Ok(body) => body,
        Err(e) => return error(e.status(), "cannot read request body"),
    };
    let Some(input) = Request::parse(&body) else {
        return error(StatusCode::BAD_REQUEST, "invalid request or missing model");
    };
    let Some(model) = g.catalog.resolve(&input.model) else {
        return error(StatusCode::NOT_FOUND, "unknown model, see /v1/models");
    };

    let provider = &model.provider;
    let (dest, url) = match (client, &provider.chat, &provider.responses) {
        (Protocol::Chat, Some(url), _) | (_, Some(url), None) => (Protocol::Chat, url),
        (_, _, Some(url)) => (Protocol::Responses, url),
        _ => return error(StatusCode::BAD_GATEWAY, "no configured endpoint"),
    };
    let (payload, aliases) = if dest == client {
        (input.native(&model.upstream, client), None)
    } else {
        let ir = match request::parse(client, &body) {
            Ok(ir) => ir,
            Err(request::InputError::ImageHandle) => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "Chat needs an image URL or data URL instead of a Responses file ID",
                );
            }
            Err(request::InputError::Invalid) => {
                return error(StatusCode::BAD_REQUEST, "invalid input for translation");
            }
        };
        (
            request::upstream(&ir, dest, &model.upstream),
            Some(ir.aliases),
        )
    };

    // Construct a fresh request. Neither gateway credentials nor auxiliary
    // headers (cookies, working directories, proxy data) belong at the vendor.
    let mut request = g
        .client
        .post(url.clone())
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/event-stream")
        .body(payload);
    if let Some(key) = model.provider.key() {
        request = request.bearer_auth(key);
    }
    // 0.1.17's upstreamHeaderWait applies before the response starts. A
    // provider may be silent much longer while producing the next body chunk.
    let mut upstream = match tokio::time::timeout(Duration::from_secs(600), request.send()).await {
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
    let first = if !upstream.headers().contains_key(CONTENT_TYPE) {
        let Some(prefix) = json_prefix(&mut upstream).await else {
            return error(StatusCode::BAD_GATEWAY, "expected a JSON object");
        };
        Some(prefix)
    } else if sse || mime.eq_ignore_ascii_case("application/json") {
        None
    } else {
        return error(
            StatusCode::BAD_GATEWAY,
            "expected a JSON or event-stream reply",
        );
    };
    if dest != client || client == Protocol::Responses {
        return crate::translate::respond(
            upstream,
            first,
            sse,
            client,
            aliases,
            &input.model,
            input.streaming(),
        )
        .await;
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
        .body(relay(upstream, first, Reply::new(&input.model, sse), sse))
        .expect("static reply headers")
}

// Without a media type, recognize a JSON object before committing the status.
// Replay the bytes unchanged through the same model rewrite as typed JSON.
async fn json_prefix(response: &mut reqwest::Response) -> Option<Bytes> {
    let mut prefix = Vec::new();
    while prefix.len() < 4096 {
        let chunk = response.chunk().await.ok()??;
        let sample = &chunk[..chunk.len().min(4096 - prefix.len())];
        let start = sample.trim_ascii_start().first().copied();
        prefix.extend_from_slice(&chunk);
        if let Some(byte) = start {
            return (byte == b'{').then(|| Bytes::from(prefix));
        }
    }
    None
}

// The response body owns the upstream connection. Backpressure and client
// cancellation propagate without a detached forwarding task or an event queue.
fn relay(response: reqwest::Response, first: Option<Bytes>, rewrite: Reply, sse: bool) -> Body {
    let source = stream::iter(first.map(Ok)).chain(response.bytes_stream());
    // Keep the existing incremental model scanner for long JSON replies.
    // Small, complete replies can also repair malformed tools and usage.
    let preview = (!sse).then(Vec::new);
    let chunks = stream::try_unfold(Some((source, rewrite, preview)), move |state| async move {
        let Some((mut source, mut rewrite, mut preview)) = state else {
            return Ok::<_, io::Error>(None);
        };
        while !rewrite.complete()
            && let Some(chunk) = source.next().await
        {
            let bytes = chunk.map_err(|_| io::Error::other("provider stream interrupted"))?;
            let out = if let Some(buf) = &mut preview {
                buf.extend_from_slice(&bytes);
                if buf.len() <= 64 * 1024 {
                    continue;
                }
                rewrite.push(&preview.take().unwrap())
            } else {
                rewrite.push(&bytes)
            };
            if !out.is_empty() {
                return Ok(Some((out, Some((source, rewrite, preview)))));
            }
        }
        if sse && !rewrite.complete_at_eof() {
            return Err(io::Error::other("provider ended before [DONE]"));
        }
        let tail = if let Some(bytes) = preview {
            rewrite.whole(&bytes)
        } else {
            rewrite.finish()
        };
        Ok((!tail.is_empty()).then_some((tail, None)))
    });
    Body::from_stream(chunks)
}

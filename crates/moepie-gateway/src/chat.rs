use std::net::{IpAddr, SocketAddr};

use axum::{
    body::{Body, Bytes},
    extract::{ConnectInfo, State, rejection::BytesRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, stream};
use moepie_protocol::{
    Protocol,
    chat::{Reply, Request},
    reply::{Error, Written},
};

use crate::{Gateway, GatewayError};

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
        (status = 408, description = "No request body progress for 60 seconds", body = GatewayError),
        (status = 413, description = "Request exceeds 512 MiB", body = GatewayError),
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
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    infer(g, headers, body, Protocol::Chat, false).await
}

#[derive(serde::Serialize, utoipa::ToSchema)]
struct ResponsesRequest {
    model: String,
    input: serde_json::Value,
    instructions: Option<String>,
    stream: Option<bool>,
    previous_response_id: Option<String>,
    store: Option<bool>,
}

#[utoipa::path(post, path = "/v1/responses", operation_id = "responses",
    request_body = ResponsesRequest,
    responses(
        (status = 200, description = "Response or incremental Responses events",
            content((Object = "application/json"), (String = "text/event-stream"))),
        (status = 400, description = "Invalid request", body = GatewayError),
        (status = 403, description = "Local access required", body = GatewayError),
        (status = 404, description = "Unknown model", body = GatewayError),
        (status = 408, description = "No request body progress for 60 seconds", body = GatewayError),
        (status = 413, description = "Request exceeds 512 MiB", body = GatewayError),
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
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let body = match body {
        Ok(body) => body,
        Err(e) => return crate::error(e.status(), "cannot read request body"),
    };
    turn(g, peer.ip(), headers, body).await
}

pub(super) async fn turn(g: Gateway, peer: IpAddr, headers: HeaderMap, body: Bytes) -> Response {
    let Some((body, pending)) = g.listener.history.begin(peer, body) else {
        return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "request exceeds 512 MiB");
    };
    parsed(g, headers, body, Protocol::Responses, pending, false).await
}

pub(super) async fn post_only() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(axum::http::header::ALLOW, "POST")],
    )
        .into_response()
}

pub(super) async fn infer(
    g: Gateway,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
    client: Protocol,
    beta: bool,
) -> Response {
    let error = |status, message| crate::failure(status, message, client);
    let body = match body {
        Ok(body) => body,
        Err(e) => return error(e.status(), "cannot read request body"),
    };
    parsed(g, headers, body, client, None, beta).await
}

async fn parsed(
    g: Gateway,
    headers: HeaderMap,
    body: Bytes,
    client: Protocol,
    pending: Option<crate::history::Pending>,
    beta: bool,
) -> Response {
    let error = |status, message| crate::failure(status, message, client);
    let Some(input) = Request::parse(&body) else {
        return error(StatusCode::BAD_REQUEST, "invalid request or missing model");
    };
    if client == Protocol::Messages && input.names_thread() {
        return crate::messages::refuse_thread();
    }
    generate(
        g,
        headers,
        &body,
        client,
        &input.model,
        input.streaming(),
        Some(Parsed {
            input: &input,
            pending,
            beta,
        }),
    )
    .await
}

pub(super) struct Parsed<'a> {
    pub input: &'a Request<'a>,
    pub pending: Option<crate::history::Pending>,
    pub beta: bool,
}

pub(super) async fn generate(
    g: Gateway,
    headers: HeaderMap,
    body: &[u8],
    client: Protocol,
    asked: &str,
    stream: bool,
    request: Option<Parsed<'_>>,
) -> Response {
    let prepared = match crate::prepare::prepare(&g, &headers, body, client, asked, stream, request)
    {
        Ok(prepared) => prepared,
        Err(reply) => return *reply,
    };
    let upstream = prepared
        .backend
        .send(
            &g,
            prepared.delivery.provider,
            prepared.body,
            prepared.delta,
        )
        .await;
    crate::deliver::finish(upstream, prepared.delivery, client, asked, stream).await
}

// Inspect small objects before committing HTTP 200. Larger native Chat
// replies retain the bounded incremental scanner for a late model field.
pub(super) async fn relay_json(
    mut response: reqwest::Response,
    first: Option<Bytes>,
    model: &str,
    mut written: Option<Written>,
    mut done: crate::completion::Completion,
) -> Result<Body, Error> {
    use crate::hold::Ended;
    let mut rewrite = Reply::new(model, false);
    let mut preview = first.map(|bytes| bytes.to_vec()).unwrap_or_default();
    // Never hold a large ordinary Chat reply for a tool scan. Retain a
    // possible marker in the preview, including a cut JSON escape for '<'.
    let mut limit = 64 * 1024;
    loop {
        if preview.len() > limit {
            if limit == 64 * 1024 && written.is_some() && Written::possible(&preview[..limit]) {
                limit = moepie_protocol::reply::LIMIT;
                continue;
            }
            break;
        }
        let Some(chunk) = response.chunk().await.map_err(|_| {
            done.finish(Ended::Failed);
            Error::Read
        })?
        else {
            done.observe(Some(&preview));
            let body = rewrite
                .checked_whole(&preview)
                .and_then(|bytes| match &mut written {
                    Some(t) => t.whole(bytes),
                    None => Ok(bytes),
                });
            done.finish(if body.is_ok() {
                Ended::Complete
            } else {
                Ended::Failed
            });
            return body.map(Body::from);
        };
        preview.extend_from_slice(&chunk);
    }
    Reply::check_prefix(&preview[..64 * 1024]).inspect_err(|_| done.finish(Ended::Failed))?;
    let first = rewrite.push(&preview);
    let rest = response
        .bytes_stream()
        .map(move |chunk| chunk.map(|bytes| rewrite.push(&bytes)))
        .map(Some)
        .chain(stream::iter([None]))
        .filter_map(move |item| {
            match &item {
                None => done.finish(Ended::Complete),
                Some(Err(_)) => done.finish(Ended::Failed),
                _ => {}
            }
            std::future::ready(item)
        });
    Ok(Body::from_stream(stream::iter([Ok(first)]).chain(rest)))
}

use std::net::{IpAddr, SocketAddr};

use axum::{
    body::{Body, Bytes},
    extract::{ConnectInfo, rejection::BytesRejection},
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
    g: Gateway,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    infer(
        g,
        headers,
        body,
        Entry {
            protocol: Protocol::Chat,
            socket_caller: None,
            beta: false,
            pending: None,
        },
    )
    .await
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
    g: Gateway,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let body = match body {
        Ok(body) => body,
        Err(e) => return crate::error(e.status(), "cannot read request body"),
    };
    turn(g, peer.ip(), headers, body, None).await
}

pub(super) async fn turn(
    g: Gateway,
    peer: IpAddr,
    headers: HeaderMap,
    body: Bytes,
    socket_caller: Option<[u8; 32]>,
) -> Response {
    let history = g.listener.history.scoped(g.identity.as_deref());
    let Some((body, pending)) = history.begin(peer, body) else {
        return crate::error(StatusCode::PAYLOAD_TOO_LARGE, "request exceeds 512 MiB");
    };
    infer(
        g,
        headers,
        Ok(body),
        Entry {
            protocol: Protocol::Responses,
            socket_caller,
            beta: false,
            pending,
        },
    )
    .await
}

pub(super) async fn post_only() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(axum::http::header::ALLOW, "POST")],
    )
        .into_response()
}

pub(super) struct Entry {
    pub socket_caller: Option<[u8; 32]>,
    pub protocol: Protocol,
    pub beta: bool,
    pub pending: Option<crate::history::Pending>,
}

pub(super) async fn infer(
    g: Gateway,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
    entry: Entry,
) -> Response {
    let Entry {
        protocol: client,
        socket_caller,
        beta,
        pending,
    } = entry;
    let error = move |status, message| crate::failure(status, message, client);
    let body = match body {
        Ok(body) => body,
        Err(e) => return error(e.status(), "cannot read request body"),
    };
    let (alive, comments) = crate::hold::KeepAlive::channel();
    let notes = alive.comments.opening();
    let work = async move {
        let Some(input) = Request::parse(&body) else {
            return (
                error(StatusCode::BAD_REQUEST, "invalid request or missing model"),
                String::new(),
            );
        };
        if client == Protocol::Messages && input.names_thread() {
            return (crate::messages::refuse_thread(), input.model);
        }
        let ask = Ask {
            protocol: client,
            model: &input.model,
            socket_caller,
            body: &body,
            headers: &headers,
            stream: input.streaming(),
            beta,
            input: Some(&input),
            purpose: Purpose::Generate,
        };
        let frame = g.pin();
        if let Some(r) = crate::own::disabled::check(&frame, ask) {
            return (r, input.model);
        }
        let reply = crate::run::serve(g, frame, ask, pending, alive).await;
        (reply, input.model)
    };
    crate::run::opening(client, comments, notes, Box::pin(work)).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    Generate,
    Count,
    Classify,
}

/// A logical request, borrowed for the lifetime of all its attempts. The
/// parsed view is absent when the model was supplied by the URL.
#[derive(Clone, Copy)]
pub(super) struct Ask<'a> {
    pub socket_caller: Option<[u8; 32]>,
    pub protocol: Protocol,
    pub model: &'a str,
    pub body: &'a [u8],
    pub headers: &'a HeaderMap,
    pub stream: bool,
    pub beta: bool,
    pub input: Option<&'a Request<'a>>,
    pub purpose: Purpose,
}

pub(super) async fn generate(
    g: Gateway,
    ask: Ask<'_>,
    pending: Option<crate::history::Pending>,
) -> Response {
    let frame = g.pin();
    if let Some(r) = crate::own::disabled::check(&frame, ask) {
        return r;
    }
    crate::run::serve(g, frame, ask, pending, Default::default()).await
}

pub(super) const JSON_PREVIEW: usize = 64 * 1024;

// Inspect small objects before committing HTTP 200. Larger native Chat
// replies retain the bounded incremental scanner for a late model field.
pub(super) async fn relay_json(
    mut response: reqwest::Response,
    first: Option<Bytes>,
    mut rewrite: Reply,
    mut written: Option<Written>,
    mut done: crate::completion::Completion,
) -> Result<Body, Error> {
    use crate::hold::Ended;
    let mut preview = first.map(|bytes| bytes.to_vec()).unwrap_or_default();
    // Never hold a large ordinary Chat reply for a tool scan. Retain a
    // possible marker in the preview, including a cut JSON escape for '<'.
    let mut limit = JSON_PREVIEW;
    loop {
        if preview.len() > limit {
            if limit == JSON_PREVIEW
                && ((written.is_some() && Written::possible(&preview[..limit]))
                    || Reply::inspect(&preview[..limit]))
            {
                limit = moepie_protocol::reply::LIMIT;
                continue;
            }
            if limit == JSON_PREVIEW && done.recalling() {
                limit = crate::recall::WHOLE;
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
    Reply::check_prefix(&preview[..JSON_PREVIEW]).inspect_err(|_| done.finish(Ended::Failed))?;
    let first = rewrite.push(&preview);
    // Keep forwarding immediately. Only a usage callback needs a copy, and
    // only a complete object within the reference sniffer's 8 MiB budget counts.
    let mut capture =
        (done.accounting() && preview.len() <= crate::recall::WHOLE).then_some(preview);
    let rest = response
        .bytes_stream()
        .map(Some)
        .chain(stream::iter([None]))
        .filter_map(move |item| {
            let result = match item {
                None => {
                    done.observe(capture.as_deref());
                    done.finish(Ended::Complete);
                    None
                }
                Some(Err(e)) => {
                    done.finish(Ended::Failed);
                    Some(Err(e))
                }
                Some(Ok(bytes)) => {
                    if let Some(buf) = &mut capture {
                        if bytes.len() <= crate::recall::WHOLE - buf.len() {
                            buf.extend_from_slice(&bytes);
                        } else {
                            capture = None;
                        }
                    }
                    Some(Ok(rewrite.push(&bytes)))
                }
            };
            std::future::ready(result)
        });
    Ok(Body::from_stream(stream::iter([Ok(first)]).chain(rest)))
}

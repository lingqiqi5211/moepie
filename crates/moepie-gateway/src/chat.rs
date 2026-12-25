use std::net::{IpAddr, SocketAddr};

use axum::{
    body::{Body, Bytes},
    extract::{ConnectInfo, State, rejection::BytesRejection},
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, stream};
use moepie_protocol::{
    Protocol,
    chat::{Reply, Request},
    reply::{Error, Written},
    request,
    textcalls::Names,
};

use crate::{Gateway, GatewayError, vendor};
use moepie_protocol::quirks::Rules;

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
    let Some((body, pending)) = g.history.begin(peer, body) else {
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

fn select(
    model: &moepie_core::providers::Model,
    client: Protocol,
) -> Option<(Protocol, &reqwest::Url)> {
    use Protocol::{Chat, Gemini, Messages, Responses};
    let p = &model.provider;
    let preferred = if let Some(wire) = p
        .chat
        .iter()
        .chain(&p.responses)
        .find_map(|u| Rules::new(u.host_str()?, "", &model.upstream).preferred())
    {
        wire
    } else if moepie_protocol::claude_model(&model.upstream) && p.anthropic.is_some() {
        Messages
    } else {
        client
    };
    [preferred, Chat, Responses, Messages, Gemini]
        .into_iter()
        .find_map(|wire| {
            let url = match wire {
                Chat => &p.chat,
                Responses => &p.responses,
                Messages => &p.anthropic,
                Gemini => &p.gemini,
            };
            url.as_ref().map(|url| (wire, url))
        })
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
    input: &'a Request<'a>,
    pending: Option<crate::history::Pending>,
    beta: bool,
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
    let (input, pending, beta) = request
        .map(|r| (Some(r.input), r.pending, r.beta))
        .unwrap_or_default();
    let error = |status, message| crate::failure(status, message, client);
    let Some(model) = g.catalog.resolve(asked).or_else(|| {
        (client == Protocol::Gemini)
            .then(|| crate::gemini::auto(&g.catalog, asked))
            .flatten()
    }) else {
        return error(StatusCode::NOT_FOUND, "unknown model, see /v1/models");
    };

    let provider = &model.provider;
    // generateContent assembles an upstream stream. Prefer the normal
    // translation order unless the request needs Gemini's image settings.
    let preferred =
        if client == Protocol::Gemini && !stream && !moepie_protocol::gemini::image_config(body) {
            Protocol::Chat
        } else {
            client
        };
    let Some((dest, url)) = select(model, preferred) else {
        return error(StatusCode::BAD_GATEWAY, "no configured endpoint");
    };
    let load = |key: &str| provider.signatures.as_ref()?.load(key);
    let rules = Rules::new(url.host_str().unwrap_or_default(), "", &model.upstream);
    let rules = if dest == Protocol::Messages {
        rules.messages_endpoint(
            provider.chat.as_ref().and_then(|u| u.host_str()),
            provider.responses.as_ref().and_then(|u| u.host_str()),
        )
    } else {
        rules
    };
    let native_request = dest == client
        && (stream
            || match client {
                Protocol::Gemini => false,
                Protocol::Chat => !rules.collect_chat(),
                _ => true,
            });
    let (payload, tools) = if native_request {
        let payload = match input {
            Some(input) => input.native(&model.upstream, client),
            None => body.to_vec(),
        };
        let names = Names::native(client, &payload);
        (payload, crate::translate::Tools::Native(names))
    } else {
        let mut ir = match request::for_upstream(client, dest, body) {
            Ok(ir) => ir,
            Err(request::InputError::PreviousResponse(id)) => {
                let status = StatusCode::BAD_REQUEST;
                let error = crate::ErrorDetail {
                    kind: crate::error_kind(status).into(),
                    code: Some("previous_response_not_found".into()),
                    param: Some("previous_response_id".into()),
                    message: format!("Previous response with id '{id}' not found."),
                };
                return (status, axum::Json(GatewayError { error })).into_response();
            }
            Err(request::InputError::ImageHandle) => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "The upstream needs an image URL or data URL instead of a Responses file ID",
                );
            }
            Err(request::InputError::NoCallableTools) => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "no callable tools match allowedFunctionNames",
                );
            }
            Err(request::InputError::Invalid) => {
                return error(StatusCode::BAD_REQUEST, "invalid input for translation");
            }
        };
        // Restore call IDs before encoding, including Google-compatible Chat.
        moepie_protocol::gemini::restore(&mut ir, load);
        rules.prepare(&mut ir, dest);
        (
            request::encode_for(&ir, dest, rules),
            crate::translate::Tools::Cross(Names::from_tools(&ir.tools), ir.aliases),
        )
    };

    // Construct a fresh request. Neither gateway credentials nor auxiliary
    // headers (cookies, working directories, proxy data) belong at the vendor.
    let payload = if dest == Protocol::Chat && (native_request || rules.gemini_chat()) {
        rules.signatures(payload, load)
    } else {
        payload
    };
    let payload = rules.body(
        dest,
        payload,
        moepie_protocol::quirks::Options {
            translated: !native_request,
            ..Default::default()
        },
    );
    let mut target = url.clone();
    if beta && dest == Protocol::Messages {
        target.query_pairs_mut().append_pair("beta", "true");
    }
    if let Some(path) = rules.mantle_path(url.path()) {
        target.set_path(&path);
    }
    if dest == Protocol::Gemini {
        let name = model
            .upstream
            .strip_prefix("models/")
            .unwrap_or(&model.upstream);
        target
            .path_segments_mut()
            .expect("validated URL")
            .push(&format!("{name}:streamGenerateContent"));
        target.set_query(Some("alt=sse"));
    }
    let native = (client == Protocol::Responses && dest == client).then_some(provider.as_ref());
    let delta = native.and_then(|p| pending.as_ref()?.delta(p, &payload));
    let bili = vendor::bili(target.path(), &headers);
    let request = vendor::headers(
        (g.post)(&g.client, target),
        rules,
        &headers,
        dest,
        provider.key(),
        &payload,
    )
    .headers(bili)
    .header(CONTENT_TYPE, "application/json");
    let send = |builder| async {
        g.learned
            .send(&provider.id, builder)
            .await
            .map_err(|e| match e {
                vendor::SendError::Timeout => {
                    error(StatusCode::GATEWAY_TIMEOUT, "provider timed out")
                }
                vendor::SendError::Transport => {
                    error(StatusCode::BAD_GATEWAY, "cannot reach provider")
                }
            })
    };
    // 0.1.17's upstreamHeaderWait applies before the response starts. A
    // provider may be silent much longer while producing the next body chunk.
    let first = if let Some(delta) = delta {
        let attempt = request.try_clone().expect("no body yet").body(delta);
        let upstream = match send(attempt).await {
            Ok(r) => r,
            Err(r) => return r,
        };
        if matches!(upstream.status().as_u16(), 400 | 404 | 422) {
            if let Some(reply) = crate::diagnostics::previous(upstream, provider.key()).await {
                return reply;
            }
            None
        } else {
            Some(upstream)
        }
    } else {
        None
    };
    let upstream = match first {
        Some(r) => r,
        None => match send(request.body(payload)).await {
            Ok(r) => r,
            Err(r) => return r,
        },
    };
    let response = finish(upstream, provider, client, dest, tools, asked, stream).await;
    match pending {
        Some(keep) => keep.capture(response, native),
        None => response,
    }
}

async fn finish(
    upstream: reqwest::Response,
    provider: &std::sync::Arc<moepie_core::providers::Provider>,
    client: Protocol,
    dest: Protocol,
    tools: crate::translate::Tools,
    asked: &str,
    stream: bool,
) -> Response {
    let error = |status, message| crate::failure(status, message, client);
    let status = upstream.status();
    if status.is_client_error() || status.is_server_error() {
        return crate::diagnostics::rejected(upstream, provider.key(), client).await;
    }
    if !status.is_success() {
        return error(StatusCode::BAD_GATEWAY, "unexpected provider status");
    }
    crate::translate::respond(upstream, client, dest, tools, asked, stream, provider).await
}

// Inspect small objects before committing HTTP 200. Larger native Chat
// replies retain the bounded incremental scanner for a late model field.
pub(super) async fn relay_json(
    mut response: reqwest::Response,
    first: Option<Bytes>,
    model: &str,
    mut written: Option<Written>,
) -> Result<Body, Error> {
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
        let Some(chunk) = response.chunk().await.map_err(|_| Error::Read)? else {
            let bytes = rewrite.checked_whole(&preview)?;
            return Ok(Body::from(match &mut written {
                Some(t) => t.whole(bytes)?,
                None => bytes,
            }));
        };
        preview.extend_from_slice(&chunk);
    }
    Reply::check_prefix(&preview[..64 * 1024])?;
    let first = rewrite.push(&preview);
    let rest = response
        .bytes_stream()
        .map(move |chunk| chunk.map(|bytes| rewrite.push(&bytes)));
    Ok(Body::from_stream(stream::iter([Ok(first)]).chain(rest)))
}

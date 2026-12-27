//! Anthropic routes share the gateway's catalog, body limit and access guard.
use crate::{ErrorDetail, Gateway, chat, diagnostics};
use axum::{
    Json,
    body::{Body, Bytes},
    extract::rejection::BytesRejection,
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
};
use moepie_protocol::{Protocol, chat::Request, reply, request};
use reqwest::RequestBuilder;
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
pub(super) struct MessagesError {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub error: MessageDetail,
}

#[derive(Serialize, ToSchema)]
pub(super) struct MessageDetail {
    #[serde(flatten)]
    pub error: ErrorDetail,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<ThreadDetails>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct ThreadDetails {
    error_code: &'static str,
}

// A continuation omits history. This error tells the client to send the
// complete conversation again before the gateway selects any provider.
pub(super) fn refuse_thread() -> Response {
    let status = StatusCode::BAD_REQUEST;
    (status, Json(MessagesError {
        kind: "error",
        error: MessageDetail {
            error: ErrorDetail {
                kind: crate::error_kind(status).into(),
                message: "Message Threads are not supported by this gateway; send the full conversation without thread.".into(),
                code: None,
                param: None,
            },
            details: Some(ThreadDetails { error_code: "thread_unsupported_request" }),
        },
    })).into_response()
}

#[derive(Serialize, ToSchema)]
struct MessagesRequest {
    model: String,
    messages: Vec<Value>,
    system: Option<Value>,
    tools: Option<Vec<Value>>,
    max_tokens: Option<u64>,
    stream: Option<bool>,
}

#[derive(Serialize, ToSchema)]
struct TokenCount {
    input_tokens: usize,
}

#[utoipa::path(post,path="/v1/messages",operation_id="messages",
    request_body=MessagesRequest,
    responses(
        (status=200,description="Message or incremental content blocks",content((Object="application/json"),(String="text/event-stream"))),
        (status=400,description="Invalid request",body=MessagesError),
        (status=403,description="Local access required",body=MessagesError),
        (status=404,description="Unknown model",body=MessagesError),
        (status=408,description="No request body progress for 60 seconds",body=MessagesError),
        (status=413,description="Request exceeds 512 MiB",body=MessagesError),
        (status=415,description="Unsupported or repeated Content-Type",body=MessagesError),
        (status="default",description="Upstream error",body=MessagesError,headers(("Retry-After"=String,description="Provider delay in seconds or HTTP date")))
    )
)]
pub(super) async fn forward(
    g: Gateway,
    uri: axum::http::Uri,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let beta = beta_query(&headers, &uri);
    chat::infer(
        g,
        headers,
        body,
        chat::Entry {
            socket_caller: None,
            protocol: Protocol::Messages,
            beta,
            pending: None,
        },
    )
    .await
}

fn beta_query(headers: &HeaderMap, uri: &axum::http::Uri) -> bool {
    headers
        .get("user-agent")
        .is_some_and(|v| v.as_bytes().starts_with(b"claude-cli/"))
        && uri
            .query()
            .and_then(|query| query.split('&').find_map(|s| s.strip_prefix("beta=")))
            == Some("true")
}

pub(super) fn headers(
    req: RequestBuilder,
    rules: moepie_protocol::quirks::Rules<'_>,
    incoming: &HeaderMap,
    key: Option<&str>,
    body: &[u8],
) -> RequestBuilder {
    crate::vendor::headers(
        req,
        rules,
        incoming,
        Protocol::Messages,
        crate::vendor::HeaderContext::new(key, body),
    )
}

#[cfg(test)]
#[path = "../../../tests/unit-rust/src/messages_headers.rs"]
mod tests;

fn error(status: StatusCode, message: &'static str) -> Response {
    crate::failure(status, message, Protocol::Messages)
}

#[utoipa::path(post,path="/v1/messages/count_tokens",operation_id="countMessageTokens",
    request_body=MessagesRequest,
    responses(
        (status=200,description="Provider count or local estimate",body=TokenCount),
        (status=400,description="Invalid request",body=MessagesError),
        (status=403,description="Local access required",body=MessagesError),
        (status=408,description="No request body progress for 60 seconds",body=MessagesError),
        (status=413,description="Request exceeds 512 MiB",body=MessagesError),
        (status=415,description="Unsupported or repeated Content-Type",body=MessagesError),
        (status="default",description="Upstream error",body=MessagesError)
    )
)]
pub(super) async fn token_count(
    g: Gateway,
    incoming: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let body = match body {
        Ok(value) => value,
        Err(e) => return error(e.status(), "cannot read request body"),
    };
    let Some(input) = Request::parse(&body) else {
        return error(StatusCode::BAD_REQUEST, "invalid request or missing model");
    };
    let ask = chat::Ask {
        protocol: Protocol::Messages,
        model: &input.model,
        headers: &incoming,
        body: &body,
        stream: false,
        beta: false,
        socket_caller: None,
        input: Some(&input),
        purpose: chat::Purpose::Count,
    };
    chat::generate(g, ask, None).await
}
pub(super) fn estimate(input: &Request<'_>) -> Response {
    estimate_bytes(&input.count_body(&input.model))
}
fn estimate_bytes(payload: &[u8]) -> Response {
    match request::estimate(payload) {
        Some(input_tokens) => Json(TokenCount { input_tokens }).into_response(),
        None => error(StatusCode::BAD_REQUEST, "invalid message content"),
    }
}
pub(super) enum Count {
    Done(Response),
    Retry(Response),
}
pub(super) async fn count_on(
    (g, plugin): (&Gateway, Option<crate::plugins::Call>),
    ask: &chat::Ask<'_>,
    model: &moepie_core::providers::Model,
    dispatch: &crate::send::Dispatch<'_>,
    opts: crate::prepare::Options<'_>,
) -> Count {
    let incoming = ask.headers;
    let input = ask.input.expect("messages count");
    let payload = input.count_body(&model.upstream);
    let mut url = model.provider.anthropic.clone().expect("count endpoint");
    url.path_segments_mut()
        .expect("validated endpoint")
        .push("count_tokens");
    let key = if opts.candidate.provider.is_remote() {
        None
    } else {
        model.provider.key()
    };
    let rules = moepie_protocol::quirks::Rules::new(
        url.host_str().unwrap_or_default(),
        "",
        &model.upstream,
    )
    .messages_endpoint(
        model.provider.chat.as_ref().and_then(|u| u.host_str()),
        model.provider.responses.as_ref().and_then(|u| u.host_str()),
    );
    let count = rules.body(Protocol::Messages, payload.clone(), Default::default());
    let count = match opts.extra(count, ask.protocol) {
        Ok(v) => v,
        Err(reply) => return Count::Done(*reply),
    };
    let req = headers(
        (g.post)(&g.client, url.clone()),
        rules,
        incoming,
        key,
        &count,
    )
    .headers(crate::vendor::bili(url.path(), incoming))
    .header(CONTENT_TYPE, "application/json");
    let sent = if let Some(plugin) = plugin {
        match opts.headers(req).build() {
            Ok(request) => plugin.send(g, dispatch, &request, &count).await,
            Err(_) => Err(crate::send::SendError::Transport),
        }
    } else {
        g.listener
            .learned
            .prepared(
                &model.provider.id,
                opts.headers(req.body(count)),
                &crate::vendor::Transport::new(rules, url.path()),
                dispatch,
            )
            .await
    };
    let upstream = match sent {
        Err(crate::send::SendError::Full) => {
            let (status, message) = crate::body::Error::Full.detail();
            return Count::Done(error(status, message));
        }
        Ok(up) if dispatch.peer.is_some() && up.status().as_u16() == 508 => {
            return Count::Done(crate::run::peer::looped(Protocol::Messages));
        }
        Ok(up) => up,
        _ => {
            return Count::Retry(crate::rejection(
                StatusCode::BAD_GATEWAY,
                diagnostics::named_error(&model.provider, "cannot reach provider"),
                Protocol::Messages,
            ));
        }
    };
    let reply = count_reply(upstream, model, &payload).await;
    if reply.status() == StatusCode::TOO_MANY_REQUESTS {
        Count::Retry(reply)
    } else {
        Count::Done(reply)
    }
}

async fn count_reply(
    mut upstream: reqwest::Response,
    model: &moepie_core::providers::Model,
    payload: &[u8],
) -> Response {
    let status = upstream.status();
    if !status.is_success() {
        if matches!(status.as_u16(), 404 | 405 | 501) {
            return estimate_bytes(payload);
        }
        if status.is_redirection() {
            return error(StatusCode::BAD_GATEWAY, "unexpected provider status");
        }
        let (_, mut detail, delay) = diagnostics::read(upstream, model.provider.key()).await;
        if status == StatusCode::BAD_REQUEST && unsupported(&detail.message) {
            return estimate_bytes(payload);
        }
        let prefix = if detail.message.contains("超过模型最大上下文长度") {
            "prompt is too long: "
        } else {
            ""
        };
        detail.message = format!(
            "{prefix}{}: {}",
            diagnostics::provider_name(&model.provider),
            detail.message
        );
        detail.kind = crate::error_kind(status).into();
        return diagnostics::reject(
            status,
            diagnostics::visible(&model.provider, detail, status),
            delay,
            Protocol::Messages,
        );
    }
    let mut bytes = Vec::new();
    loop {
        match upstream.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= reply::LIMIT - bytes.len() => {
                bytes.extend_from_slice(&chunk)
            }
            Ok(None) => break,
            _ => return error(StatusCode::BAD_GATEWAY, "invalid provider count"),
        }
    }
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return error(StatusCode::BAD_GATEWAY, "invalid provider count");
    };
    if let Err(failure) = reply::check_failure(&value) {
        let (status, detail) = diagnostics::failure(failure, &model.provider, false);
        return crate::rejection(status, detail, Protocol::Messages);
    }
    if !value["input_tokens"].is_u64() {
        return error(StatusCode::BAD_GATEWAY, "invalid provider count");
    }
    (
        status,
        [(CONTENT_TYPE, "application/json")],
        Body::from(bytes),
    )
        .into_response()
}

// An unsupported count endpoint can be estimated. An unsupported field in
// a real count request must still reach the caller as a validation error.
fn unsupported(message: &str) -> bool {
    let msg = message
        .trim_matches([':', ' ', '\t', '\n', '\r', '.', '。'])
        .to_ascii_lowercase();
    if matches!(
        msg.as_str(),
        "unsupported" | "unimplemented" | "not supported" | "not implemented"
    ) {
        return true;
    }
    let start = msg
        .strip_prefix("this ")
        .or_else(|| msg.strip_prefix("the "))
        .unwrap_or(&msg);
    for name in ["endpoint", "api", "method", "operation"] {
        if ["unsupported", "unimplemented"].iter().any(|w| {
            start
                .strip_prefix(&format!("{w} {name}"))
                .is_some_and(|tail| tail.is_empty() || tail.starts_with(':'))
        }) || start.strip_prefix(name).is_some_and(unsupported_suffix)
        {
            return true;
        }
    }
    for name in [
        "count_tokens",
        "counttokens",
        "token counting",
        "counting tokens",
    ] {
        for (i, _) in msg.match_indices(name) {
            let (before, after) = (&msg[..i], &msg[i + name.len()..]);
            if !before.ends_with(word) && unsupported_suffix(after) {
                return true;
            }
            if !after.starts_with(word)
                && [
                    "unsupported ",
                    "unimplemented ",
                    "does not support ",
                    "doesn't support ",
                ]
                .iter()
                .any(|prefix| {
                    before
                        .strip_suffix(prefix)
                        .is_some_and(|s| !s.ends_with(word))
                })
            {
                return true;
            }
        }
    }
    msg.split(['，', '。', ',', ':', '：', ';', '；'])
        .enumerate()
        .any(|(i, clause)| {
            let clause = clause.trim_end();
            for word in ["不支持", "未实现"] {
                if let Some(before) = count_prefix(without_qualifier(clause))
                    && before.trim_end().ends_with(word)
                {
                    return true;
                }
                if let Some(before) = clause.strip_suffix(word) {
                    let before = before
                        .strip_suffix(['暂', '尚'])
                        .unwrap_or(before)
                        .trim_end();
                    if count_prefix(without_qualifier(before)).is_some()
                        || (i == 0
                            && matches!(
                                before.strip_prefix(['该', '此', '本']).unwrap_or(before),
                                "端点" | "接口"
                            ))
                    {
                        return true;
                    }
                }
            }
            false
        })
}

// The reference uses ASCII word boundaries. A parameter such as
// `count_tokens_options` does not imply that counting itself is unavailable.
fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn unsupported_suffix(s: &str) -> bool {
    [
        " not supported",
        " not implemented",
        " is not supported",
        " is not implemented",
        " is unsupported",
        " is unimplemented",
    ]
    .iter()
    .any(|phrase| {
        s.strip_prefix(phrase)
            .is_some_and(|tail| !tail.starts_with(word))
    })
}

fn without_qualifier(s: &str) -> &str {
    s.strip_suffix("接口")
        .or_else(|| s.strip_suffix("功能"))
        .unwrap_or(s)
        .trim_end()
}

fn count_prefix(s: &str) -> Option<&str> {
    s.strip_suffix("count_tokens")
        .or_else(|| s.strip_suffix("counttokens"))
        .or_else(|| s.strip_suffix("令牌计数"))
        .or_else(|| s.strip_suffix("计数")?.trim_end().strip_suffix("token"))
}

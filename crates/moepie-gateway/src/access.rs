//! Every route, including unknown paths and method fallbacks, goes through
//! this layer. This first listener is strictly local. It trusts no proxies.

use std::net::{IpAddr, SocketAddr};

use axum::{
    extract::{ConnectInfo, Request},
    http::{
        HeaderMap, Method, StatusCode,
        header::{CONTENT_TYPE, HOST, ORIGIN},
        uri::Authority,
    },
    middleware::Next,
    response::Response,
};

const FORWARDING: &[&str] = &[
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "x-real-ip",
    "cf-connecting-ip",
    "true-client-ip",
    "tailscale-user-login",
];

pub async fn guard(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let headers = request.headers();
    use moepie_protocol::Protocol;
    let client = match request.uri().path() {
        crate::MESSAGES | crate::SHORT_MESSAGES | crate::COUNT => Protocol::Messages,
        crate::INTERACTIONS => Protocol::Gemini,
        path if path == "/v1beta/models" || path.starts_with("/v1beta/models/") => Protocol::Gemini,
        _ => Protocol::Chat,
    };
    let error = |status, message| crate::failure(status, message, client);
    if !peer.ip().is_loopback()
        || FORWARDING.iter().any(|&key| headers.contains_key(key))
        || !single(headers, HOST).is_some_and(local_authority)
        || (headers.contains_key(ORIGIN) && !single(headers, ORIGIN).is_some_and(local_origin))
    {
        return error(
            StatusCode::FORBIDDEN,
            "only direct local requests are accepted",
        );
    }
    if request.method() == Method::POST
        && (client != Protocol::Chat
            || matches!(
                request.uri().path(),
                crate::CHAT | crate::SHORT_CHAT | crate::RESPONSES | crate::SHORT_RESPONSES
            ))
        && !inference_content_type(headers)
    {
        return error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "expected application/json",
        );
    }
    next.run(request).await
}

fn inference_content_type(headers: &HeaderMap) -> bool {
    let mime = if headers.contains_key(CONTENT_TYPE) {
        let Some(value) = single(headers, CONTENT_TYPE) else {
            return false;
        };
        let mime = value.split(';').next().unwrap_or_default().trim();
        if mime.eq_ignore_ascii_case("application/json") {
            return true;
        }
        Some(mime)
    } else {
        None
    };
    // A browser can send simple POSTs without preflight. Keep the CLI's
    // curl -d compatibility only outside browser requests. Always parse JSON.
    if headers.contains_key(ORIGIN) || headers.keys().any(|h| h.as_str().starts_with("sec-fetch-"))
    {
        return false;
    }
    mime.is_none_or(|value| {
        value.eq_ignore_ascii_case("application/x-www-form-urlencoded")
            || value.eq_ignore_ascii_case("text/plain")
    })
}

fn single(headers: &HeaderMap, key: axum::http::HeaderName) -> Option<&str> {
    let mut values = headers.get_all(key).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

fn local_origin(value: &str) -> bool {
    value
        .strip_prefix("http://")
        .or_else(|| value.strip_prefix("https://"))
        .is_some_and(local_authority)
}

fn local_authority(value: &str) -> bool {
    let Ok(authority) = value.parse::<Authority>() else {
        return false;
    };
    let host = authority.host();
    if value.contains('@') || (value.len() != host.len() && authority.port_u16().is_none()) {
        return false;
    }
    let ip = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    host.eq_ignore_ascii_case("localhost")
        || ip.parse::<IpAddr>().is_ok_and(|addr| addr.is_loopback())
}

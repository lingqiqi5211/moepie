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

use crate::error;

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
    // Simple cross-origin browser POSTs can carry arbitrary JSON as text/plain.
    // Require a single JSON media type before reading the body on both routes.
    if request.method() == Method::POST
        && matches!(request.uri().path(), crate::CHAT | crate::SHORT_CHAT)
        && !single(headers, CONTENT_TYPE).is_some_and(|value| {
            let media_type = value.split(';').next().unwrap_or_default().trim();
            media_type.eq_ignore_ascii_case("application/json")
        })
    {
        return error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "expected application/json",
        );
    }
    next.run(request).await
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

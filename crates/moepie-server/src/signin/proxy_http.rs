//! A single authenticated HTTP/1 exchange per connection. CONNECT hands both
//! sockets to the tunnel. Plain requests keep Hyper's streaming body framing.
use super::dial;
use axum::{
    body::Body,
    http::{HeaderMap, HeaderValue, Method, Request, Response, Uri, header, uri::Authority},
};
use hyper::{body::Incoming, client::conn::http1, server::conn, service::service_fn, upgrade};
use hyper_util::rt::{TokioIo, TokioTimer};
use reqwest::Url;
use std::{io, sync::Mutex, time::Duration};
use tokio::{io::copy_bidirectional, net::TcpStream, task::JoinSet};

enum Exchange {
    Tunnel(upgrade::OnUpgrade, TcpStream),
    Http(JoinSet<()>),
}

pub(super) async fn serve(socket: TcpStream, proxy: &Url, auth: &str) {
    let exchange = Mutex::new(None);
    let handler = service_fn(|req: Request<Incoming>| async {
        let tunnel = req.method() == Method::CONNECT;
        match forward(req, proxy, auth, &exchange).await {
            Some(reply) => Ok(reply),
            None if tunnel => Ok(Response::builder().status(502).body(Body::empty()).unwrap()),
            // Bun treats a plain HTTP status as a vendor reply. Fail the local
            // transport instead so a failed SOCKS dial stays a proxy error.
            None => Err(io::Error::from(io::ErrorKind::ConnectionAborted)),
        }
    });
    let result = conn::http1::Builder::new()
        .keep_alive(false)
        .max_buf_size(16_384)
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(30))
        .serve_connection(TokioIo::new(socket), handler)
        .with_upgrades()
        .await;
    match exchange.into_inner().unwrap_or_else(|e| e.into_inner()) {
        Some(Exchange::Tunnel(upgrade, mut peer)) if result.is_ok() => {
            if let Ok(socket) = upgrade.await {
                let _ = copy_bidirectional(&mut TokioIo::new(socket), &mut peer).await;
            }
        }
        Some(Exchange::Http(mut driver)) => driver.shutdown().await,
        _ => (),
    }
}

fn strip_hop_headers(headers: &mut HeaderMap) {
    let named: Vec<_> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|s| s.to_str().ok())
        .flat_map(|s| s.split(','))
        .filter_map(|name| name.trim().parse::<header::HeaderName>().ok())
        .collect();
    for name in named {
        headers.remove(name);
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "proxy-connection",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(name);
    }
}

async fn forward(
    mut req: Request<Incoming>,
    proxy: &Url,
    auth: &str,
    exchange: &Mutex<Option<Exchange>>,
) -> Option<Response<Body>> {
    let mut credentials = req.headers().get_all(header::PROXY_AUTHORIZATION).iter();
    if credentials.next()?.as_bytes() != auth.as_bytes() || credentials.next().is_some() {
        return None;
    }
    let authority = req.uri().authority()?.clone();
    if req.method() == Method::CONNECT {
        if req.uri().scheme().is_some() || req.uri().path_and_query().is_some() {
            return None;
        }
        let peer = dial(proxy, &authority).await.ok()?;
        *exchange.lock().ok()? = Some(Exchange::Tunnel(upgrade::on(&mut req), peer));
        return Some(Response::new(Body::empty()));
    }
    if req.uri().scheme_str() != Some("http") || req.headers().contains_key(header::UPGRADE) {
        return None;
    }
    let dest = match authority.port() {
        Some(_) => authority.clone(),
        None => format!("{authority}:80").parse::<Authority>().ok()?,
    };
    let host = HeaderValue::from_str(authority.as_str()).ok()?;
    let path = req.uri().path_and_query()?.clone();
    *req.uri_mut() = Uri::builder().path_and_query(path).build().ok()?;
    strip_hop_headers(req.headers_mut());
    req.headers_mut().insert(header::HOST, host);
    let peer = dial(proxy, &dest).await.ok()?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(peer)).await.ok()?;
    let mut driver = JoinSet::new();
    driver.spawn(async move {
        let _ = connection.await;
    });
    *exchange.lock().ok()? = Some(Exchange::Http(driver));
    let mut reply = sender.send_request(req).await.ok()?;
    strip_hop_headers(reply.headers_mut());
    Some(reply.map(Body::new))
}

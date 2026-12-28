//! A child owns its proxy, including all accepted tunnels. Only the child
//! receives the temporary Basic credential. The persistent route stays intact.

use crate::outbound::Clients;

#[path = "proxy_http.rs"]
mod http;
#[cfg(test)]
#[path = "../../../../tests/unit-rust/tests/assembly/plugin_relay.rs"]
mod relay_tests;
use axum::http::uri::Authority;
use moepie_core::{
    logins::{Error, nonce, proxy::Route},
    plugins::rpc::{MAX_CALLS, MAX_STREAMS},
    proc::Command,
};
use reqwest::Url;
use std::{io, net::IpAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
    time::timeout,
};

enum Admission {
    Wait(usize),
    Refuse(usize),
}

pub struct ChildProxy {
    address: Option<Url>,
    worker: Option<JoinHandle<()>>,
}

impl ChildProxy {
    pub async fn resolve(
        clients: &Clients,
        target: &Url,
        route: &Route,
        loopback: bool,
    ) -> Result<Self, Error> {
        Self::choose(clients, target, route.choice(), loopback).await
    }

    pub(super) async fn choose(
        clients: &Clients,
        target: &Url,
        choice: Option<&str>,
        loopback: bool,
    ) -> Result<Self, Error> {
        let address = clients
            .child_proxy(target, choice)
            .await
            .map_err(|_| Error::Proxy)?;
        match address {
            Some(proxy) if proxy.scheme() == "socks5h" => {
                if !loopback {
                    return Err(Error::Proxy);
                }
                let (address, worker) = Self::bridge(proxy, Admission::Wait(32))?;
                Ok(Self {
                    address: Some(address),
                    worker: Some(worker),
                })
            }
            _ => Ok(Self {
                address,
                worker: None,
            }),
        }
    }

    fn bridge(proxy: Url, admission: Admission) -> Result<(Url, JoinHandle<()>), Error> {
        let bind = || {
            std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                .map_err(|_| Error::Proxy)
        };
        let mut listener = bind()?;
        if listener.local_addr().map_err(|_| Error::Proxy)?.port() == proxy.port().unwrap_or(1080) {
            // Keep the first socket until another port is reserved.
            listener = bind()?;
        }
        listener.set_nonblocking(true).map_err(|_| Error::Proxy)?;
        let listener = TcpListener::from_std(listener).map_err(|_| Error::Proxy)?;
        let local = listener.local_addr().map_err(|_| Error::Proxy)?;
        let key = nonce()?;
        let address =
            Url::parse(&format!("http://child:{key}@{local}")).map_err(|_| Error::Proxy)?;
        // Ask the same HTTP client used by callers to encode Basic once. No I/O.
        let request = reqwest::Client::builder()
            .no_proxy()
            .build()
            .map_err(|_| Error::Proxy)?
            .get(address.clone())
            .basic_auth("child", Some(key))
            .build()
            .map_err(|_| Error::Proxy)?;
        let auth = request
            .headers()
            .get(reqwest::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or(Error::Proxy)?;
        let route = Arc::new((proxy, auth.to_owned()));
        let worker = tokio::spawn(async move {
            let mut active = JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    _ = active.join_next(), if !active.is_empty() => {},
                    next = listener.accept(), if !matches!(admission, Admission::Wait(n) if active.len() >= n) => {
                        let Ok((stream, _)) = next else { break };
                        // Pooled CONNECT tunnels can outlive their calls. At the
                        // limit, close the new socket instead of queuing forever.
                        if matches!(admission, Admission::Refuse(n) if active.len() >= n) {
                            continue;
                        }
                        let route = route.clone();
                        active.spawn(async move { http::serve(stream, &route.0, &route.1).await });
                    }
                }
            }
        });
        Ok((address, worker))
    }

    pub fn apply(&self, mut cmd: Command) -> Command {
        for name in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "no_proxy",
        ] {
            cmd = cmd.env_remove(name);
        }
        if let Some(url) = &self.address {
            for key in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
                cmd = cmd.env(key, url.as_str());
            }
            cmd = cmd.env("NO_PROXY", "localhost,127.0.0.1,::1");
        }
        cmd
    }

    pub async fn close(mut self) {
        if let Some(worker) = self.worker.take() {
            worker.abort();
            let _ = worker.await;
        }
    }
}

impl Drop for ChildProxy {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.abort();
        }
    }
}

pub(crate) fn for_plugin(proxy: Url) -> Option<(String, JoinHandle<()>)> {
    // One listener serves every seat on this route. Allow one socket per
    // concurrent call plus a second set for pooled streaming connections.
    let budget = Admission::Refuse(MAX_CALLS + MAX_STREAMS);
    let (address, worker) = ChildProxy::bridge(proxy, budget).ok()?;
    Some((address.into(), worker))
}

async fn dial(proxy: &Url, dest: &Authority) -> io::Result<TcpStream> {
    let bad = io::ErrorKind::InvalidInput;
    if dest.as_str().contains('@') {
        return Err(bad.into());
    }
    let host = dest.host().trim_matches(['[', ']']);
    if dest.port_u16().unwrap_or(0) == 0
        || host.is_empty()
        || host.len() > 255
        || host.trim_end_matches('.').eq_ignore_ascii_case("localhost")
        || host
            .trim_end_matches('.')
            .to_ascii_lowercase()
            .ends_with(".localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback() || ip.is_unspecified())
    {
        return Err(bad.into());
    }
    let addr = proxy.host_str().ok_or(bad)?.trim_matches(['[', ']']);
    timeout(Duration::from_secs(30), async {
        let mut stream = TcpStream::connect((addr, proxy.port().unwrap_or(1080))).await?;
        negotiate(&mut stream, proxy, dest).await?;
        Ok(stream)
    })
    .await?
}

fn field(bytes: &mut Vec<u8>, value: &str) -> io::Result<()> {
    let mut decoded = Vec::new();
    let mut rest = value;
    while let Some((before, after)) = rest.split_once('%') {
        decoded.extend_from_slice(before.as_bytes());
        let (code, tail) = after
            .split_at_checked(2)
            .ok_or(io::ErrorKind::InvalidInput)?;
        decoded.push(u8::from_str_radix(code, 16).map_err(|_| io::ErrorKind::InvalidInput)?);
        rest = tail;
    }
    decoded.extend_from_slice(rest.as_bytes());
    bytes.push(
        decoded
            .len()
            .try_into()
            .map_err(|_| io::ErrorKind::InvalidInput)?,
    );
    bytes.extend(decoded);
    Ok(())
}

async fn negotiate(stream: &mut TcpStream, proxy: &Url, dest: &Authority) -> io::Result<()> {
    let bad = io::ErrorKind::InvalidData;
    let login = !proxy.username().is_empty() || proxy.password().is_some();
    stream
        .write_all(if login { &[5, 2, 0, 2] } else { &[5, 1, 0] })
        .await?;
    match stream.read_u16().await? {
        0x0500 => (),
        0x0502 if login => {
            let mut buf = vec![1];
            field(&mut buf, proxy.username())?;
            field(&mut buf, proxy.password().unwrap_or_default())?;
            stream.write_all(&buf).await?;
            if stream.read_u16().await? != 0x0100 {
                return Err(bad.into());
            }
        }
        _ => return Err(bad.into()),
    }
    let mut buf = vec![5, 1, 0];
    let host = dest.host().trim_matches(['[', ']']);
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            buf.push(1);
            buf.extend(ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            buf.push(4);
            buf.extend(ip.octets());
        }
        Err(_)
            if host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')) =>
        {
            buf.extend([3, host.len() as u8]);
            buf.extend(host.as_bytes());
        }
        _ => return Err(bad.into()),
    }
    buf.extend(dest.port_u16().ok_or(bad)?.to_be_bytes());
    stream.write_all(&buf).await?;
    let mut header = [0; 4];
    stream.read_exact(&mut header).await?;
    let count = match header {
        [5, 0, 0, 1] => 4,
        [5, 0, 0, 4] => 16,
        [5, 0, 0, 3] => usize::from(stream.read_u8().await?),
        _ => return Err(bad.into()),
    };
    stream.read_exact(&mut [0; 257][..count + 2]).await?;
    Ok(())
}

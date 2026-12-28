//! A child owns its proxy, including all accepted tunnels. Only the child
//! receives the temporary Basic credential. The persistent route stays intact.

use crate::outbound::Clients;
use axum::http::uri::Authority;
use moepie_core::{
    logins::{Error, nonce, proxy::Route},
    proc::Command,
};
use reqwest::Url;
use std::{io, net::IpAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
    time::timeout,
};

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
                Self::bridge(proxy).await
            }
            _ => Ok(Self {
                address,
                worker: None,
            }),
        }
    }

    async fn bridge(proxy: Url) -> Result<Self, Error> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| Error::Proxy)?;
        let local = listener.local_addr().map_err(|_| Error::Proxy)?;
        if proxy.port().unwrap_or(1080) == local.port() {
            return Err(Error::Proxy);
        }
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
                    _ = active.join_next(), if !active.is_empty() => {},
                    next = listener.accept(), if active.len() < 32 => {
                        let Ok((stream, _)) = next else { break };
                        let route = route.clone();
                        active.spawn(async move { serve(stream, &route.0, &route.1).await });
                    }
                }
            }
        });
        Ok(Self {
            address: Some(address),
            worker: Some(worker),
        })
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

async fn serve(mut downstream: TcpStream, proxy: &Url, auth: &str) -> io::Result<()> {
    let handshake = async {
        let dest = connect_request(&mut downstream, auth).await?;
        let host = proxy
            .host_str()
            .ok_or(io::ErrorKind::InvalidInput)?
            .trim_matches(['[', ']']);
        let mut upstream = TcpStream::connect((host, proxy.port().unwrap_or(1080))).await?;
        negotiate(&mut upstream, proxy, &dest).await?;
        Ok::<_, io::Error>(upstream)
    };
    let Ok(Ok(mut upstream)) = timeout(Duration::from_secs(30), handshake).await else {
        return downstream
            .write_all(
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
    };
    downstream
        .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
        .await?;
    copy_bidirectional(&mut downstream, &mut upstream).await?;
    Ok(())
}

async fn connect_request(stream: &mut TcpStream, auth: &str) -> io::Result<Authority> {
    let bad = io::ErrorKind::InvalidInput;
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        if bytes.len() == 16384 {
            return Err(bad.into());
        }
        bytes.push(stream.read_u8().await?);
    }
    let mut lines = std::str::from_utf8(&bytes).map_err(|_| bad)?.split("\r\n");
    let dest = lines
        .next()
        .and_then(|line| line.strip_prefix("CONNECT "))
        .and_then(|line| line.strip_suffix(" HTTP/1.1"))
        .ok_or(bad)?;
    let mut credentials = lines
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("proxy-authorization"));
    if credentials.next().map(|(_, v)| v.trim()) != Some(auth)
        || credentials.next().is_some()
        || dest.contains('@')
    {
        return Err(bad.into());
    }
    let dest = dest.parse::<Authority>().map_err(|_| bad)?;
    let host = dest.host().trim_matches(['[', ']']);
    if dest.port_u16().unwrap_or(0) == 0
        || host.is_empty()
        || host.len() > 255
        || host.trim_end_matches('.').eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback() || ip.is_unspecified())
    {
        return Err(bad.into());
    }
    Ok(dest)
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

//! Browser redirects and pasted addresses compete for the same one-shot sender.
use super::lock;
use crate::management::login::CallbackBlocked;
use hyper::{Method, Request, Response, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use moepie_core::logins::Error;
use reqwest::Url;
use std::{
    convert::Infallible, future::poll_fn, io::ErrorKind, net::Ipv4Addr, pin::Pin, sync::Mutex,
    task::Poll, time::Duration,
};
use tokio::{net::TcpListener, sync::oneshot, time::timeout};

type Answer = Result<String, Error>;
struct Delivery(oneshot::Sender<Answer>, Answer);
impl Delivery {
    fn send(self) -> Result<(), Error> {
        self.0.send(self.1).map_err(|_| Error::Callback)
    }
}

/// Reserve an ephemeral IPv4 loopback port before constructing the vendor URL.
pub struct Loopback(TcpListener, u16);
impl Loopback {
    pub fn reserve() -> Result<Self, Error> {
        let socket = bind(0).map_err(|_| Error::Unavailable)?;
        let port = socket.local_addr().map_err(|_| Error::Unavailable)?.port();
        Ok(Self(socket, port))
    }
    pub fn port(&self) -> u16 {
        self.1
    }
}

pub(super) struct Destination {
    listener: Mutex<Option<TcpListener>>,
    redirect: String,
    state: String,
    send: Mutex<Option<oneshot::Sender<Answer>>>,
}
pub(super) struct Browser {
    pub destination: Destination,
    pub receive: oneshot::Receiver<Answer>,
    pub blocked: Option<CallbackBlocked>,
    pub port: Option<u16>,
}
pub(super) type Bind = fn(u16) -> std::io::Result<TcpListener>;
pub(super) fn bind(port: u16) -> std::io::Result<TcpListener> {
    let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))?;
    socket.set_nonblocking(true)?;
    TcpListener::from_std(socket)
}
impl Browser {
    pub fn prepare(
        redirect: String,
        state: String,
        paste_only: bool,
        bind: Bind,
        reserved: Option<Loopback>,
    ) -> Result<Self, Error> {
        let url = Url::parse(&redirect).map_err(|_| Error::Callback)?;
        if url.as_str() != redirect
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(Error::Callback);
        }
        let port = match (url.scheme(), url.host_str(), url.port()) {
            ("http", Some("127.0.0.1" | "localhost"), Some(p)) if p != 0 => Some(p),
            ("https", Some(_), _) if paste_only => None,
            _ => return Err(Error::Callback),
        };
        let (listener, blocked) = match (reserved, port.filter(|_| !paste_only)) {
            (Some(l), Some(_)) if url.host_str() == Some("127.0.0.1") => (Some(l.0), None),
            (Some(_), _) => return Err(Error::Callback),
            (None, None) => (None, None),
            (None, Some(port)) => match bind(port) {
                Ok(l) => (Some(l), None),
                Err(e) if e.kind() == ErrorKind::AddrInUse => (None, Some(CallbackBlocked::Busy)),
                Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                    (None, Some(CallbackBlocked::Reserved))
                }
                Err(_) => return Err(Error::Unavailable),
            },
        };
        if let Some(socket) = &listener {
            let addr = socket.local_addr().map_err(|_| Error::Callback)?;
            if addr.ip() != Ipv4Addr::LOCALHOST || Some(addr.port()) != port {
                return Err(Error::Callback);
            }
        }
        let (tx, receive) = oneshot::channel();
        Ok(Self {
            destination: Destination {
                redirect,
                state,
                send: Mutex::new(Some(tx)),
                listener: Mutex::new(listener),
            },
            receive,
            blocked,
            port,
        })
    }
}
impl Destination {
    pub fn waiting(&self) -> bool {
        lock(&self.send).is_some()
    }
    pub fn close(&self) {
        lock(&self.listener).take();
    }
    pub fn listening(&self) -> bool {
        lock(&self.listener).is_some()
    }
    pub fn accept(&self, text: &str) -> Result<(), Error> {
        if text.len() > 16384 {
            return Err(Error::Callback);
        }
        self.claim(text.trim())?.send()
    }
    fn claim(&self, text: &str) -> Result<Delivery, Error> {
        if text.len() > 16384
            || text.chars().any(|c| c.is_control() || c.is_whitespace())
            || text.contains('#')
            || text.split_once('?').map(|p| p.0) != Some(&self.redirect)
        {
            return Err(Error::Callback);
        }
        let url = Url::parse(text).map_err(|_| Error::Callback)?;
        let (mut state, mut code, mut refused) = (None, None, false);
        for (k, v) in url.query_pairs() {
            match k.as_ref() {
                "state" if state.is_none() => state = Some(v),
                "code"
                    if code.is_none()
                        && !v.trim().is_empty()
                        && !v.chars().any(char::is_control) =>
                {
                    code = Some(v.into_owned())
                }
                "error" if !refused && !v.is_empty() => refused = true,
                "state" | "code" | "error" => return Err(Error::Callback),
                _ => {}
            }
        }
        if state.as_deref() != Some(&self.state) || refused == code.is_some() {
            return Err(Error::Callback);
        }
        let sender = lock(&self.send).take().ok_or(Error::Callback)?;
        Ok(Delivery(sender, code.ok_or(Error::Refused)))
    }
    fn request(&self, request: Request<Incoming>) -> Result<Delivery, Error> {
        let uri = request.uri();
        if request.method() != Method::GET || uri.authority().is_some() || uri.scheme().is_some() {
            return Err(Error::Callback);
        }
        let host = request
            .headers()
            .get("host")
            .and_then(|s| s.to_str().ok())
            .ok_or(Error::Callback)?;
        if host.contains(['/', '?', '#', '@', '\\']) {
            return Err(Error::Callback);
        }
        self.claim(&format!("http://{host}{uri}"))
    }

    pub async fn listen(&self) {
        self.serve(|cx| {
            let guard = lock(&self.listener);
            let Some(listener) = guard.as_ref() else {
                return Poll::Ready(Err(ErrorKind::NotConnected.into()));
            };
            listener.poll_accept(cx).map_ok(|(socket, _)| socket)
        })
        .await;
        self.close();
    }

    // Own the connections inside this future. Canceling drops even idle sockets
    // synchronously, without leaving detached HTTP tasks on the runtime.
    async fn serve<S>(
        &self,
        mut accept: impl FnMut(&mut std::task::Context<'_>) -> Poll<std::io::Result<S>>,
    ) where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send,
    {
        let mut work = Vec::new();
        let mut accepting = true;
        loop {
            let more = accepting && work.len() < 8 && self.waiting();
            if !more && work.is_empty() {
                break;
            }
            tokio::select! {
                biased;
                won = completed(&mut work), if !work.is_empty() => if won { break; },
                socket = poll_fn(&mut accept), if more => match socket {
                    Ok(socket) => work.push(Box::pin(self.respond(socket))),
                    Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::ConnectionAborted | ErrorKind::WouldBlock | ErrorKind::ConnectionReset) => tokio::task::yield_now().await,
                    Err(_) => accepting = false,
                }
            }
        }
    }

    async fn respond<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
        &self,
        socket: S,
    ) -> bool {
        // Claim before writing so paste cannot race us. Send only after Hyper
        // finishes or the socket fails or reaches its original time limit.
        let claimed = Mutex::new(None);
        let service = service_fn(|request| {
            let (status, body) = if let Ok(answer) = self.request(request) {
                *lock(&claimed) = Some(answer);
                (200, "Return to Moepie to check sign-in.")
            } else {
                (400, "Invalid callback.")
            };
            std::future::ready(Ok::<_, Infallible>(
                Response::builder()
                    .status(status)
                    .header("Cache-Control", "no-store")
                    .header("Referrer-Policy", "no-referrer")
                    .header("Content-Type", "text/plain; charset=utf-8")
                    .body(body.to_owned())
                    .unwrap(),
            ))
        });
        let connection = http1::Builder::new()
            .keep_alive(false)
            .max_buf_size(32768)
            .serve_connection(TokioIo::new(socket), service);
        let _ = timeout(Duration::from_secs(3), connection).await;
        if let Some(answer) = lock(&claimed).take() {
            let _ = answer.send();
            return true;
        }
        false
    }
}

async fn completed<F: Future<Output = bool>>(work: &mut Vec<Pin<Box<F>>>) -> bool {
    poll_fn(|cx| {
        for (i, task) in work.iter_mut().enumerate() {
            if let Poll::Ready(won) = task.as_mut().poll(cx) {
                drop(work.swap_remove(i));
                return Poll::Ready(won);
            }
        }
        Poll::Pending
    })
    .await
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/tests/signin/transport.rs"]
mod transport;

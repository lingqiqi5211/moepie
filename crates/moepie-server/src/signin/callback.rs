//! Browser redirects and pasted addresses compete for the same one-shot sender.
use super::lock;
use crate::management::login::CallbackBlocked;
use hyper::{Method, Request, Response, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use moepie_core::logins::Error;
use reqwest::Url;
use std::{convert::Infallible, io::ErrorKind, sync::Mutex, time::Duration};
use tokio::{net::TcpListener, sync::oneshot, time::timeout};

type Answer = Result<String, Error>;
pub(super) struct Destination {
    redirect: String,
    state: String,
    send: Mutex<Option<oneshot::Sender<Answer>>>,
}
pub(super) struct Browser {
    pub destination: Destination,
    pub listener: Option<TcpListener>,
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
        let (listener, blocked) = match port.filter(|_| !paste_only) {
            None => (None, None),
            Some(port) => match bind(port) {
                Ok(l) => (Some(l), None),
                Err(e) if e.kind() == ErrorKind::AddrInUse => (None, Some(CallbackBlocked::Busy)),
                Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                    (None, Some(CallbackBlocked::Reserved))
                }
                Err(_) => return Err(Error::Unavailable),
            },
        };
        let (tx, receive) = oneshot::channel();
        Ok(Self {
            destination: Destination {
                redirect,
                state,
                send: Mutex::new(Some(tx)),
            },
            listener,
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
    pub fn accept(&self, text: &str) -> Result<(), Error> {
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
        sender
            .send(code.ok_or(Error::Refused))
            .map_err(|_| Error::Callback)
    }
    fn request(&self, request: Request<Incoming>) -> Result<(), Error> {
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
        self.accept(&format!("http://{host}{uri}"))
    }
    // Bound each connection and stop serving on cancellation or deadline. No
    // request logging, redirects, external resources, or echoes of the URI.
    pub async fn listen(&self, listener: TcpListener) {
        while self.waiting() {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            let service = service_fn(|request| async move {
                let (status, body) = if self.request(request).is_ok() {
                    (200, "Return to Moepie to check sign-in.")
                } else {
                    (400, "Invalid callback.")
                };
                Ok::<_, Infallible>(
                    Response::builder()
                        .status(status)
                        .header("Cache-Control", "no-store")
                        .header("Referrer-Policy", "no-referrer")
                        .header("Content-Type", "text/plain; charset=utf-8")
                        .body(body.to_owned())
                        .unwrap(),
                )
            });
            let connection = http1::Builder::new()
                .keep_alive(false)
                .max_buf_size(32768)
                .serve_connection(TokioIo::new(socket), service);
            let _ = timeout(Duration::from_secs(3), connection).await;
        }
    }
}

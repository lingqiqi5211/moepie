//! A retry can only happen before `start` returns a response. The stream
//! worker owns just one connection and has no HTTP callback or request body.
use super::{
    Failure, Reply, Sent, Transport, Turn,
    frames::{self, Frame, History},
    limits,
    pool::{self, Connection, Kept, Key, Pool},
};
use axum::{
    body::Bytes,
    http::{HeaderMap, Method, StatusCode, Version, header},
};
use futures_util::{SinkExt, StreamExt, stream};
use moepie_protocol::reply::kind;
use reqwest::{Body, Client, Request, Response};
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::mpsc,
    time::{Instant, timeout},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::{client::generate_key, derive_accept_key},
        protocol::{Role, WebSocketConfig, frame::coding::CloseCode},
    },
};

const DIAL: Duration = Duration::from_secs(30);
const SILENCE: Duration = Duration::from_secs(300);
const PRELUDE: usize = 8;

fn eligible(turn: &Turn<'_>) -> Option<String> {
    let req = &turn.request;
    if req.method() != Method::POST
        || req.url().origin() != turn.endpoint.origin()
        || req.url().path() != turn.endpoint.path()
    {
        return None;
    }
    let raw = req.body()?.as_bytes()?;
    let body = match req.headers().get(header::CONTENT_ENCODING) {
        None => raw,
        Some(v) if v.as_bytes().eq_ignore_ascii_case(b"zstd") => turn.plain_zstd?,
        _ => return None,
    };
    frames::message(body, req.headers())
}

fn headers(source: &HeaderMap) -> HeaderMap {
    let mut h = HeaderMap::new();
    for (key, value) in source {
        if !frames::reserved(key.as_str())
            && !matches!(
                key.as_str(),
                "accept"
                    | "accept-encoding"
                    | "x-idempotency-key"
                    | "idempotency-key"
                    | "x-codex-turn-state"
                    | "x-openai-internal-codex-responses-lite"
                    | "openai-beta"
            )
        {
            h.append(key, value.clone());
        }
    }
    h.insert(
        "openai-beta",
        "responses_websockets=2026-02-06".parse().unwrap(),
    );
    h
}

fn valid(h: &HeaderMap, key: &str) -> bool {
    let token = |name: &str, expected: &[u8]| {
        h.get_all(name).iter().any(|v| {
            v.as_bytes()
                .split(|&b| b == b',')
                .any(|s| s.trim_ascii().eq_ignore_ascii_case(expected))
        })
    };
    token("connection", b"upgrade")
        && token("upgrade", b"websocket")
        && h.get_all(header::SEC_WEBSOCKET_ACCEPT).iter().count() == 1
        && h[header::SEC_WEBSOCKET_ACCEPT] == derive_accept_key(key.as_bytes())
        && !h.contains_key(header::SEC_WEBSOCKET_EXTENSIONS)
        && !h.contains_key(header::SEC_WEBSOCKET_PROTOCOL)
}

async fn dial(client: &Client, req: &Request) -> Result<Connection, Failure> {
    let key = generate_key();
    let reply = client
        .get(req.url().clone())
        .version(Version::HTTP_11)
        .headers(headers(req.headers()))
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_VERSION, "13")
        .header(header::SEC_WEBSOCKET_KEY, &key)
        .send()
        .await
        .map_err(|_| Failure::Network)?;
    if reply.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Err(Failure::Handshake(reply.status().as_u16()));
    }
    if !valid(reply.headers(), &key) {
        return Err(Failure::Protocol);
    }
    let mut headers = HeaderMap::new();
    for (key, value) in reply.headers() {
        if !frames::reserved(key.as_str()) {
            headers.append(key, value.clone());
        }
    }
    let upgraded = reply.upgrade().await.map_err(|_| Failure::Protocol)?;
    let config = WebSocketConfig::default()
        .read_buffer_size(16 << 10)
        .write_buffer_size(0)
        .max_frame_size(Some(crate::access::BODY_LIMIT))
        .max_message_size(Some(crate::access::BODY_LIMIT));
    let wire = WebSocketStream::from_raw_socket(upgraded, Role::Client, Some(config)).await;
    Ok(Connection {
        wire,
        headers,
        opened: Instant::now(),
    })
}

impl Transport {
    pub(super) async fn attempt(
        &self,
        turn: &Turn<'_>,
        (outbound, global): super::Policy<'_>,
    ) -> Result<Reply, Failure> {
        let req = &turn.request;
        let host = &req.url().origin().ascii_serialization();
        let route = pool::handshake(
            host,
            turn.proxy.filter(|v| !v.trim().is_empty()).or(Some(global)),
        );
        if self.pool.blocked(&route, None) {
            return Err(Failure::Bypass);
        }
        let body = eligible(turn).ok_or(Failure::Ineligible)?;
        let client = outbound
            .for_upgrade(req.url(), turn.proxy)
            .await
            .map_err(|_| Failure::Policy)?
            .into_client();
        let key = pool::key(turn, &body, global);
        let mut history = key.and_then(|_| History::parse(&body));
        if let (Some(key), Some(next)) = (key, &history)
            && let Some(kept) = self.pool.take(key).await
        {
            let delta = kept.history.delta(&kept.id, &body, next, turn.translated);
            let msg =
                frames::create(delta.as_deref().unwrap_or(&body)).ok_or(Failure::Ineligible)?;
            if !self.pool.blocked(host, Some(msg.len())) {
                let exchange = Exchange::new(kept.conn, self.pool.clone(), key, history.take());
                if let Ok(reply) = exchange.start(msg, true, host).await {
                    return Ok(reply);
                }
                history = History::parse(&body);
            }
        }
        let msg = frames::create(&body).ok_or(Failure::Ineligible)?;
        if self.pool.blocked(host, Some(msg.len())) {
            return Err(Failure::TooBig);
        }
        let connection = timeout(DIAL, dial(&client, req))
            .await
            .unwrap_or(Err(Failure::Timeout))
            .inspect_err(|err| {
                if !matches!(err, Failure::Handshake(401 | 402 | 429 | 500..)) {
                    self.pool.refuse(&route, None);
                }
            })?;
        Exchange::new(
            connection,
            self.pool.clone(),
            key.unwrap_or_default(),
            history,
        )
        .start(msg, false, host)
        .await
    }
}

struct Exchange {
    conn: Connection,
    pool: Arc<Pool>,
    key: Key,
    history: Option<History>,
}

impl Exchange {
    fn new(conn: Connection, pool: Arc<Pool>, key: Key, history: Option<History>) -> Self {
        Self {
            conn,
            pool,
            key,
            history,
        }
    }
    async fn read(&mut self) -> Result<Option<(Frame, String)>, Failure> {
        loop {
            match self.conn.wire.next().await {
                Some(Ok(Message::Text(s))) => {
                    let raw = s.trim();
                    let frame = Frame::parse(raw)?;
                    if frame.timing() {
                        return Ok(None);
                    }
                    if frame.kind == kind::ITEM_DONE
                        && let Some(history) = &mut self.history
                        && history.record(raw).is_none()
                    {
                        self.history = None;
                    }
                    return Ok(Some((frame, raw.into())));
                }
                Some(Ok(Message::Close(Some(c)))) if c.code == CloseCode::Size => {
                    return Err(Failure::TooBig);
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(Message::Binary(_))) => return Ok(None),
                _ => return Err(Failure::Cut),
            }
        }
    }
    async fn start(mut self, msg: String, reused: bool, host: &str) -> Result<Reply, Failure> {
        let bytes = msg.len();
        timeout(DIAL, self.conn.wire.send(Message::Text(msg.into())))
            .await
            .map_err(|_| Failure::Timeout)?
            .map_err(|_| Failure::Cut)?;
        let mut h = self.conn.headers.clone();
        let mut pending = Vec::new();
        let sent = Sent::Socket { bytes };
        for _ in 0..PRELUDE {
            let Some((frame, raw)) = timeout(SILENCE, self.read())
                .await
                .map_err(|_| Failure::Timeout)?
                .inspect_err(|e| {
                    if *e == Failure::TooBig {
                        self.pool.refuse(host, Some(bytes));
                    }
                })?
            else {
                continue;
            };
            let name = frame.kind.as_str();
            if name == "error" && reused {
                return Err(Failure::Cut);
            }
            let metadata = matches!(name, limits::EVENT | frames::META);
            if (metadata || name == "error")
                && let Some((status, body)) = frames::prelude(name, &raw, &mut h)?
            {
                return Ok(Reply {
                    response: response(h, status, body.into()),
                    sent,
                });
            }
            pending.extend(frames::sse(name, &raw));
            if terminal(name) {
                self.finish(frame);
                return Ok(Reply {
                    response: response(h, StatusCode::OK, pending.into()),
                    sent,
                });
            }
            if !metadata {
                break;
            }
        }
        Ok(Reply {
            response: response(h, StatusCode::OK, self.stream(pending)),
            sent,
        })
    }
    fn finish(self, frame: Frame) {
        if frame.kind == kind::COMPLETED
            && let (Some(id), Some(history)) = (frame.id(), self.history)
        {
            self.pool.put(
                self.key,
                Kept {
                    conn: self.conn,
                    history,
                    id,
                },
            );
        }
    }
    fn stream(self, pending: Vec<u8>) -> Body {
        let (tx, rx) = mpsc::channel(1);
        let mut stop = self.pool.stop.subscribe();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _=stop.wait_for(|&v|v)=>(),
                _=tx.closed()=>(),
                _=self.pump(&tx)=>(),
            }
        });
        let first = stream::iter((!pending.is_empty()).then_some(Ok(Bytes::from(pending))));
        let rest = stream::unfold(Some(rx), |rx| async move {
            let mut rx = rx?;
            let (chunk, last) = rx.recv().await.unwrap_or((Err(Failure::Cut), true));
            Some((chunk, (!last).then_some(rx)))
        });
        Body::wrap_stream(first.chain(rest))
    }
    async fn pump(mut self, tx: &mpsc::Sender<(Result<Bytes, Failure>, bool)>) {
        loop {
            let result = timeout(SILENCE, self.read())
                .await
                .unwrap_or(Err(Failure::Timeout));
            let (frame, raw) = match result {
                Ok(Some(pair)) => pair,
                Ok(None) => continue,
                Err(e) => {
                    let _ = tx.send((Err(e), true)).await;
                    return;
                }
            };
            let done = terminal(&frame.kind);
            let data = frames::sse(&frame.kind, &raw);
            // Reserve capacity before returning the wire. Sending wakes a reader
            // which may immediately start the next turn on another thread.
            let Ok(slot) = tx.reserve().await else { return };
            if done {
                self.finish(frame);
                slot.send((Ok(data.into()), true));
                return;
            }
            slot.send((Ok(data.into()), false));
        }
    }
}
fn terminal(name: &str) -> bool {
    matches!(
        name,
        kind::COMPLETED | kind::FAILED | kind::INCOMPLETE | "response.done" | "error"
    )
}
fn response(mut h: HeaderMap, status: StatusCode, body: Body) -> Response {
    let mime = if status.is_success() {
        "text/event-stream"
    } else {
        "application/json"
    };
    h.insert(header::CONTENT_TYPE, mime.parse().unwrap());
    let mut reply = axum::http::Response::new(body);
    *reply.status_mut() = status;
    *reply.headers_mut() = h;
    reply.into()
}

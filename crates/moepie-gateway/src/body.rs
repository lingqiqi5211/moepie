//! Bounded request intake, shared by the HTTP adapter and socket turns.
//! Route handlers keep the returned Bytes (or a clone) for as long as they
//! retain the payload. No read deadline follows the response stream.
#[path = "body/decode.rs"]
pub(crate) mod decode;
#[path = "body/room.rs"]
pub mod room;

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use room::{Allocation, Lease, Room};
use std::{sync::Arc, time::Duration};
use tokio::time::timeout_at;

pub const LIMIT: usize = 512 << 20;
const IDLE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    TooLarge,
    Unsupported,
    Invalid,
    Timeout,
    Full,
}
impl Error {
    pub fn detail(self) -> (StatusCode, &'static str) {
        match self {
            Self::TooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "request exceeds gateway body limit",
            ),
            Self::Unsupported => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported request encoding or content type",
            ),
            Self::Invalid => (StatusCode::BAD_REQUEST, "invalid request body"),
            Self::Timeout => (StatusCode::REQUEST_TIMEOUT, "request body read timed out"),
            Self::Full => (
                StatusCode::SERVICE_UNAVAILABLE,
                "request body memory is full, the provider was not asked",
            ),
        }
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (status, msg) = self.detail();
        (status, [("connection", "close")], msg).into_response()
    }
}

struct Buffer {
    data: Vec<u8>,
    _allocation: Option<Allocation>,
    limit: usize,
    room: Arc<Room>,
}
impl Buffer {
    fn new(reader: &Reader) -> Self {
        Self {
            data: Vec::new(),
            _allocation: None,
            limit: reader.limit,
            room: reader.room.clone(),
        }
    }
    fn append(&mut self, part: &[u8]) -> Result<(), Error> {
        if part.len() > self.limit - self.data.len() {
            return Err(Error::TooLarge);
        }
        let needed = self.data.len() + part.len();
        if needed > self.data.capacity() {
            let capacity = needed
                .max(self.data.capacity().saturating_mul(2))
                .min(self.limit);
            // Reserve the new capacity while the old allocation is live.
            let charge = self.room.reserve(capacity)?;
            self.data
                .try_reserve_exact(capacity - self.data.len())
                .map_err(|_| Error::Full)?;
            self._allocation = Some(charge);
        }
        self.data.extend_from_slice(part);
        Ok(())
    }
}
struct Held {
    buffer: Buffer,
    _lease: Lease,
}
impl AsRef<[u8]> for Held {
    fn as_ref(&self) -> &[u8] {
        &self.buffer.data
    }
}

fn header<'a>(h: &'a HeaderMap, k: &str) -> Result<Option<&'a str>, Error> {
    let mut values = h.get_all(k).iter();
    let first = values
        .next()
        .map(|v| v.to_str())
        .transpose()
        .map_err(|_| Error::Invalid)?;
    if values.next().is_some() {
        return Err(Error::Invalid);
    }
    Ok(first)
}
fn length(h: &HeaderMap) -> Result<Option<usize>, Error> {
    let Some(raw) = header(h, "content-length")? else {
        return Ok(None);
    };
    if h.contains_key("transfer-encoding")
        || raw.is_empty()
        || !raw.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(Error::Invalid);
    }
    Ok(Some(raw.parse().map_err(|_| Error::TooLarge)?))
}
/// Keep curl -d compatibility for programs. Browser simple requests cannot
/// bypass preflight on the inference routes by choosing a form content type.
pub fn inference_content_type(h: &HeaderMap) -> bool {
    let Ok(raw) = header(h, "content-type") else {
        return false;
    };
    let mime = raw.map(|s| {
        s.split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
    });
    if mime.as_deref() == Some("application/json") {
        return true;
    }
    !h.contains_key("origin")
        && !h.keys().any(|k| k.as_str().starts_with("sec-fetch-"))
        && matches!(
            mime.as_deref(),
            None | Some("text/plain" | "application/x-www-form-urlencoded")
        )
}

#[derive(Clone)]
pub struct Reader {
    room: Arc<Room>,
    limit: usize,
}
impl Reader {
    pub fn new(room: Arc<Room>, limit: usize) -> Self {
        Self {
            room,
            limit: limit.min(LIMIT),
        }
    }
    pub async fn read(&self, headers: &mut HeaderMap, body: Body) -> Result<Bytes, Error> {
        let declared = length(headers)?;
        if declared.is_some_and(|n| n > self.limit) {
            return Err(Error::TooLarge);
        }
        let encoding = decode::Encoding::parse(header(headers, "content-encoding")?)?;
        let wire = self.receive(body, declared).await?;
        let mut lease = self.room.take(wire.data.len()).await?;
        let buffer = encoding.decode(self, wire, &mut lease).await?;
        headers.remove("content-encoding");
        headers.remove("transfer-encoding");
        headers.insert("content-length", buffer.data.len().into());
        Ok(Bytes::from_owner(Held {
            buffer,
            _lease: lease,
        }))
    }
    // Charge actual capacity while receiving. Queue only complete uploads, so
    // an idle sender cannot hold the head of the FIFO with a declared length.
    async fn receive(&self, body: Body, declared: Option<usize>) -> Result<Buffer, Error> {
        let mut stream = body.into_data_stream();
        let mut wire = Buffer::new(self);
        let mut deadline = tokio::time::Instant::now() + IDLE;
        while let Some(chunk) = timeout_at(deadline, stream.next())
            .await
            .map_err(|_| Error::Timeout)?
        {
            let chunk = chunk.map_err(|_| Error::Invalid)?;
            if chunk.is_empty() {
                if tokio::time::Instant::now() >= deadline {
                    return Err(Error::Timeout);
                }
                tokio::task::yield_now().await;
                continue;
            }
            let size = wire
                .data
                .len()
                .checked_add(chunk.len())
                .ok_or(Error::TooLarge)?;
            if size > self.limit {
                return Err(Error::TooLarge);
            }
            if declared.is_some_and(|n| size > n) {
                return Err(Error::Invalid);
            }
            wire.append(&chunk)?;
            deadline = tokio::time::Instant::now() + IDLE;
        }
        if declared.is_some_and(|n| n != wire.data.len()) {
            return Err(Error::Invalid);
        }
        Ok(wire)
    }
    /// Apply inside the identity guard to routes that take a JSON body.
    pub fn wrap(self, routes: Router) -> Router {
        routes.layer(middleware::from_fn_with_state(self, read_json))
    }
}
async fn read_json(
    State(reader): State<Reader>,
    req: Request,
    next: Next,
) -> Result<Response, Error> {
    if !matches!(*req.method(), Method::POST | Method::PUT | Method::PATCH) {
        return Ok(next.run(req).await);
    }
    if !inference_content_type(req.headers()) {
        return Err(Error::Unsupported);
    }
    let (mut parts, body) = req.into_parts();
    let bytes = reader.read(&mut parts.headers, body).await?;
    let retained = bytes.clone();
    let reply = next
        .run(Request::from_parts(parts, Body::from(bytes)))
        .await;
    drop(retained);
    Ok(reply)
}

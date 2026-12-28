//! Bounded request intake, shared by the HTTP adapter and socket turns.
//! Route handlers keep the returned Bytes (or a clone) for as long as they
//! retain the payload. No read deadline follows the response stream.
#[path = "body/decode.rs"]
#[doc(hidden)]
pub mod decode;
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

impl Room {
    /// Charge an additional upload buffer before allocating it. Never queue a
    /// second reservation behind the payload that the same caller still owns.
    pub fn reserve_upload(
        self: &Arc<Self>,
        bytes: usize,
    ) -> Result<impl Send + Sync + use<>, Error> {
        self.reserve(bytes)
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
            let cap = if needed < room::THRESHOLD {
                self.limit.min(room::THRESHOLD)
            } else {
                self.limit
            };
            let capacity = needed.max(self.data.capacity().saturating_mul(2)).min(cap);
            self.allocate(capacity)?;
        }
        self.data.extend_from_slice(part);
        Ok(())
    }
    fn allocate(&mut self, capacity: usize) -> Result<(), Error> {
        // Reserve the new capacity while the old allocation is live.
        let charge = self.room.reserve(capacity)?;
        self.data
            .try_reserve_exact(capacity - self.data.len())
            .map_err(|_| Error::Full)?;
        self._allocation = Some(charge);
        Ok(())
    }
    fn repair_size(&self, headers: &HeaderMap) -> Result<Option<usize>, Error> {
        let mime = header(headers, "content-type")?
            .map(media_type)
            .unwrap_or_default();
        if !matches!(
            self.data
                .iter()
                .find(|b| !matches!(b, b' ' | b'\r' | b'\n' | b'\t')),
            Some(b'{' | b'[')
        ) || ["multipart/", "audio/", "image/", "video/"]
            .iter()
            .any(|prefix| mime.starts_with(prefix))
            || matches!(
                mime.as_str(),
                "application/octet-stream" | "application/x-www-form-urlencoded"
            )
        {
            return Ok(None);
        }
        if std::str::from_utf8(&self.data).is_err() {
            let invalid: usize = self
                .data
                .utf8_chunks()
                .map(|chunk| chunk.invalid().len())
                .sum();
            // One three-byte replacement per damaged byte, as in encoding/json.
            let size = self.data.len() + invalid * 2;
            if size > self.limit {
                return Err(Error::TooLarge);
            }
            return Ok(Some(size));
        }
        Ok(Some(self.data.len()))
    }
    // The complete repaired size is admitted before allocating a second buffer.
    fn repair(&mut self, size: Option<usize>) -> Result<(), Error> {
        let Some(size) = size else { return Ok(()) };
        if size > self.data.len() {
            let mut fixed = Self {
                data: Vec::new(),
                _allocation: None,
                limit: self.limit,
                room: self.room.clone(),
            };
            fixed.allocate(size)?;
            for chunk in self.data.utf8_chunks() {
                fixed.data.extend_from_slice(chunk.valid().as_bytes());
                for _ in chunk.invalid() {
                    fixed.data.extend_from_slice("�".as_bytes());
                }
            }
            *self = fixed;
        }
        repair_escapes(&mut self.data);
        Ok(())
    }
}
fn unit(bytes: &[u8]) -> Option<u16> {
    let digits = bytes.strip_prefix(br"\u")?.get(..4)?;
    if !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u16::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
}
fn repair_escapes(mut data: &mut [u8]) {
    while let Some(i) = data.iter().position(|b| *b == b'\\') {
        data = &mut data[i..];
        match unit(data) {
            Some(0xd800..=0xdbff) if matches!(unit(&data[6..]), Some(0xdc00..=0xdfff)) => {
                data = &mut data[12..]
            }
            Some(0xd800..=0xdfff) => {
                data[..6].copy_from_slice(br"\ufffd");
                data = &mut data[6..];
            }
            _ => data = data.get_mut(2..).unwrap_or_default(),
        }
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
fn media_type(raw: &str) -> String {
    raw.split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}
/// Simple browser requests require a successful outer origin check.
pub fn inference_content_type(h: &HeaderMap) -> bool {
    accepts(h, false)
}
fn accepts(h: &HeaderMap, guarded: bool) -> bool {
    let Ok(raw) = header(h, "content-type") else {
        return false;
    };
    let mime = raw.map(media_type);
    if mime.as_deref() == Some("application/json")
        || guarded && matches!(mime.as_deref(), Some("" | "text/json"))
    {
        return true;
    }
    (guarded
        || (!h.contains_key("origin") && !h.keys().any(|k| k.as_str().starts_with("sec-fetch-"))))
        && matches!(
            mime.as_deref(),
            None | Some("text/plain" | "application/x-www-form-urlencoded")
        )
}

#[derive(Clone)]
pub struct Reader {
    room: Arc<Room>,
    limit: usize,
    require_browser_json: bool,
}
impl Reader {
    pub(crate) fn reserve_upload(&self, bytes: usize) -> Option<moepie_core::plugins::rpc::Charge> {
        Some(Arc::new(self.room.reserve_upload(bytes).ok()?))
    }

    pub fn new(room: Arc<Room>, limit: usize) -> Self {
        Self {
            room,
            limit: limit.min(LIMIT),
            require_browser_json: false,
        }
    }
    /// The standalone catalog has no saved browser policy or managed keys.
    /// Its documented CLI contract requires JSON for any browser request.
    pub fn catalog(room: Arc<Room>) -> Self {
        Self {
            require_browser_json: true,
            ..Self::new(room, LIMIT)
        }
    }
    /// Measure the expanded POST without allocating it. A warmup stops here.
    /// Text frames already contain valid UTF-8 and escape repair is in-place.
    pub(crate) fn socket_size(
        &self,
        input: &moepie_protocol::continuation::Input<'_>,
        items: &[moepie_protocol::continuation::Items],
    ) -> Result<usize, Error> {
        let mut size = 0;
        input.write_socket(items, |part| {
            if part.len() > self.limit - size {
                return Err(Error::TooLarge);
            }
            size += part.len();
            Ok(())
        })?;
        Ok(size)
    }
    pub(crate) async fn socket(
        &self,
        input: &moepie_protocol::continuation::Input<'_>,
        items: &[moepie_protocol::continuation::Items],
        size: usize,
    ) -> Result<Bytes, Error> {
        let lease = self.room.take(size).await?;
        let mut buffer = Buffer::new(self);
        buffer.limit = size;
        buffer.allocate(size)?;
        input.write_socket(items, |part| buffer.append(part))?;
        debug_assert_eq!(buffer.data.len(), size);
        repair_escapes(&mut buffer.data);
        Ok(Bytes::from_owner(Held {
            buffer,
            _lease: lease,
        }))
    }
    pub(crate) fn bounded(mut self, limit: usize) -> Self {
        self.limit = self.limit.min(limit);
        self
    }
    pub async fn read(&self, headers: &mut HeaderMap, body: Body) -> Result<Bytes, Error> {
        let declared = length(headers)?;
        if declared.is_some_and(|n| n > self.limit) {
            return Err(Error::TooLarge);
        }
        let encoding = decode::Encoding::parse(header(headers, "content-encoding")?)?;
        let mut wire = self.receive(body, declared).await?;
        let (buffer, lease) = if matches!(encoding, decode::Encoding::Identity) {
            let size = wire.repair_size(headers)?;
            let lease = self.room.take(size.unwrap_or(wire.data.len())).await?;
            wire.repair(size)?;
            (wire, lease)
        } else {
            let mut lease = self.room.take(wire.data.len()).await?;
            let buffer = encoding.decode(self, wire, &mut lease, headers).await?;
            (buffer, lease)
        };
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
    pub(crate) async fn prepare(&self, req: Request) -> Result<(Request, Bytes), Error> {
        let guarded =
            !self.require_browser_json && req.extensions().get::<crate::guard::Caller>().is_some();
        if !accepts(req.headers(), guarded) {
            return Err(Error::Unsupported);
        }
        let (mut parts, body) = req.into_parts();
        if guarded
            && header(&parts.headers, "content-encoding")?.is_some_and(|v| v.trim().is_empty())
        {
            parts.headers.remove("content-encoding");
        }
        let bytes = self.read(&mut parts.headers, body).await?;
        Ok((Request::from_parts(parts, Body::from(bytes.clone())), bytes))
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
    let (req, retained) = reader.prepare(req).await?;
    let reply = next.run(req).await;
    drop(retained);
    Ok(reply)
}

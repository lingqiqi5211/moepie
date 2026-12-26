//! Each byte is framed once, regardless of the transport chunk boundaries.
use super::{Bytes, Duration, Failed, HoldRules, Instant, Protocol};
use axum::http::header::CONTENT_TYPE;

pub(super) const PREFIX: usize = 1 << 20;
pub(super) const IDLE: Duration = Duration::from_secs(300);
pub(super) const FIRST_COMMENT: Duration = Duration::from_secs(3);
pub(super) const HELD: Duration = Duration::from_secs(5);
const OPEN: Duration = Duration::from_secs(15);

pub(super) enum Piece {
    Event(Bytes),
    Json(Bytes),
    Comment,
    Release,
    End,
    Error(Failed),
}

pub(super) struct Reader {
    source: reqwest::Response,
    chunk: Bytes,
    pending: Vec<u8>,
    line_start: usize,
    sniff: Option<usize>,
    json: bool,
    relay_json: bool,
    pub(super) declared_stream: bool,
    declared_json: bool,
    eof: bool,
    broken: bool,
    codec: bool,
    deadline: Option<Instant>,
    tail: Option<Instant>,
    late_reads: usize,
    comment: Option<Instant>,
    heard: Instant,
    limit: usize,
}

pub(crate) fn declared_stream(headers: &super::HeaderMap) -> bool {
    headers.get(CONTENT_TYPE).is_some_and(|v| {
        v.as_bytes()
            .split(|&c| c == b';')
            .next()
            .is_some_and(|s| s.trim_ascii().eq_ignore_ascii_case(b"text/event-stream"))
    })
}

impl Reader {
    pub fn new(source: reqwest::Response, r: &HoldRules, last: Option<Instant>) -> Self {
        // A protocol adapter can carry the original error status over HTTP 200.
        let error = source.status().as_u16() >= 400
            || source
                .headers()
                .get("x-magpie-named-status")
                .and_then(|s| s.to_str().ok()?.parse::<u16>().ok())
                .is_some_and(|s| (400..600).contains(&s));
        let declared_json = source
            .headers()
            .get(CONTENT_TYPE)
            .is_some_and(|v| v.as_bytes().starts_with(b"application/json"));
        let declared_stream = !error && declared_stream(source.headers());
        let relay_json =
            r.relay_json && !error && !source.headers().contains_key("x-magpie-named-status");
        let quiet = r.streaming && !error && r.protocol != Protocol::Gemini;
        // A final native stream passes its first frame immediately. Time spent
        // waiting for headers must not put a synthetic comment ahead of it.
        let last = last.filter(|sent| sent.elapsed() < IDLE);
        let first = if r.codec && r.last && declared_stream {
            Instant::now()
        } else {
            r.started
        };
        Self {
            source,
            chunk: Bytes::new(),
            pending: Vec::new(),
            line_start: 0,
            sniff: (!error).then_some(0),
            json: error,
            relay_json,
            declared_stream,
            declared_json,
            eof: false,
            broken: false,
            codec: r.codec,
            tail: None,
            late_reads: 0,
            deadline: r
                .first_wait
                .filter(|t| !t.is_zero() && !error)
                .and_then(|t| r.started.checked_add(t)),
            comment: quiet.then(|| last.map_or(first + FIRST_COMMENT, |t| t + HELD)),
            heard: Instant::now(),
            limit: r.whole_limit,
        }
    }

    pub fn remaining(&mut self, n: usize) {
        self.limit = n;
    }

    pub fn at_eof(&self) -> bool {
        self.eof
    }
    pub fn waiting(&self) -> bool {
        self.deadline.is_some()
    }
    pub fn started(&mut self) {
        self.deadline = None;
    }
    pub fn ended(&mut self) {
        self.tail.get_or_insert_with(|| Instant::now() + HELD);
        self.comment = None;
        self.started();
    }
    pub fn stop_comments(&mut self) {
        self.comment = None;
    }
    pub fn passing(&mut self) {
        self.started();
        if self.comment.is_some() {
            self.comment = Some(Instant::now() + OPEN);
        }
    }
    pub fn partial(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending)
    }

    fn detect(&mut self, mut at: usize) {
        while self.pending.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let head = &self.pending[at..];
        for field in [b"data:".as_slice(), b"event:", b"id:", b"retry:", b":"] {
            if head.starts_with(field) {
                self.sniff = None;
                return;
            }
            if field.starts_with(head) {
                self.sniff = Some(at);
                return;
            }
        }
        self.sniff = None;
        self.json = true;
        self.deadline = None;
        self.comment = None;
    }

    fn consume(&mut self) -> Option<Piece> {
        let cap = self.limit.saturating_sub(self.pending.len());
        if cap == 0 {
            return Some(Piece::Error(Failed::Limit));
        }
        let bytes = &self.chunk[..cap.min(self.chunk.len())];
        let n = if self.json {
            bytes.len()
        } else {
            bytes
                .iter()
                .position(|b| *b == b'\n')
                .map_or(bytes.len(), |i| i + 1)
        };
        self.pending.extend_from_slice(&self.chunk.split_to(n));
        if let Some(at) = self.sniff {
            self.detect(at);
        }
        if self.json || !self.pending.ends_with(b"\n") {
            return None;
        }
        let line = &self.pending[self.line_start..];
        if self.sniff.is_none() && matches!(line, b"\n" | b"\r\n") {
            self.line_start = 0;
            return Some(Piece::Event(self.partial().into()));
        }
        self.line_start = self.pending.len();
        None
    }

    pub async fn next(&mut self, passing: bool, release: Option<Instant>) -> Piece {
        loop {
            if !self.chunk.is_empty() {
                if let Some(p) = self.consume() {
                    return p;
                }
                continue;
            }
            // The native Chat codec scans large objects incrementally. Once the
            // preview is full it owns the rest, including late usage and cuts.
            if self.json
                && self.relay_json
                && self.pending.len()
                    > if passing {
                        0
                    } else {
                        crate::chat::JSON_PREVIEW
                    }
            {
                return Piece::Json(self.partial().into());
            }
            if self.eof {
                if !self.pending.is_empty()
                    && !self.json
                    && self.sniff.is_none()
                    && (!self.broken || !self.codec && self.pending.ends_with(b"\n"))
                {
                    return Piece::Event(self.partial().into());
                }
                if self.broken {
                    return Piece::Error(Failed::Cut);
                }
                if self.declared_stream && self.sniff.is_some() {
                    return Piece::Error(Failed::Cut);
                }
                if self.json || self.sniff.is_some() {
                    self.json = false;
                    self.sniff = None;
                    return Piece::Json(self.partial().into());
                }
                return Piece::End;
            }
            // Backpressure can keep us from polling until the tail deadline
            // has passed. Drain ready chunks without waiting or extending it.
            // Even an always-ready relay must eventually release the body.
            if self.tail.is_some_and(|at| Instant::now() >= at) {
                // The deadline limits new reads, never events already received.
                if !passing || self.late_reads >= 4096 {
                    return Piece::End;
                }
                self.late_reads += 1;
            }
            // A JSON hint suspends timers only while the wire is unknown.
            let active = !self.declared_json || self.sniff.is_none();
            let comment = self.comment.filter(|t| active && *t < self.heard + IDLE);
            tokio::select! {
                biased;
                // Only release for silence after draining this transport chunk.
                _ = wait(release) => return Piece::Release,
                _ = wait(self.deadline.filter(|_| active)) => return Piece::Error(Failed::Slow),
                _ = wait(comment) => {
                    if self.heard.elapsed() >= IDLE {
                        self.comment = None;
                        continue;
                    }
                    self.comment=Some(Instant::now()+if passing {OPEN} else {HELD});
                    return Piece::Comment;
                }
                part = self.source.chunk() => match part {
                    Ok(Some(b)) => {self.chunk=b; self.heard=Instant::now();}
                    ended => {self.eof=true;self.broken=ended.is_err();}
                },
                _ = wait(self.tail) => return Piece::End,
            }
        }
    }
}

async fn wait(t: Option<Instant>) {
    match t {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

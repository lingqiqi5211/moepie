//! The downstream body owns the provider response. Dropping a client drops
//! the pending read too, including when no terminal event has arrived yet.
use crate::error;
use axum::{
    body::{Body, Bytes},
    http::{
        StatusCode,
        header::{CACHE_CONTROL, CONTENT_TYPE},
    },
    response::Response,
};
use futures_util::stream;
use moepie_core::clock::{Clock, SystemClock};
use moepie_protocol::{
    Protocol,
    reply::{Error, Responses, Translation},
};
use std::{
    io,
    sync::atomic::{AtomicU64, Ordering},
};

static SERIAL: AtomicU64 = AtomicU64::new(0);

enum Codec {
    Native(Responses),
    Cross(Box<Translation>),
}

impl Codec {
    fn complete(&self) -> bool {
        match self {
            Self::Native(n) => n.complete(),
            Self::Cross(t) => t.complete(),
        }
    }

    fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        match self {
            Self::Native(n) => n.push(bytes),
            Self::Cross(t) => t.push(bytes),
        }
    }

    fn whole(&mut self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        match self {
            Self::Native(n) => n.whole(bytes),
            Self::Cross(t) => t.whole(bytes),
        }
    }
}

pub(super) async fn respond(
    mut upstream: reqwest::Response,
    first: Option<Bytes>,
    sse: bool,
    client: Protocol,
    aliases: Option<std::collections::HashMap<String, moepie_protocol::ir::ToolAlias>>,
    model: &str,
    stream: bool,
) -> Response {
    let native = aliases.is_none();
    let mut codec = if let Some(aliases) = aliases {
        let now = SystemClock.now();
        let id = format!(
            "{:x}_{:x}",
            now.as_nanosecond(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        Codec::Cross(Box::new(
            Translation::new(client, model, stream, &id, now.as_second().max(0) as u64)
                .with_aliases(aliases),
        ))
    } else {
        Codec::Native(Responses::new(model))
    };
    let output_stream = if native { sse } else { stream };
    let mut response = Response::builder().status(upstream.status());
    response = if output_stream {
        response
            .header(CONTENT_TYPE, "text/event-stream")
            .header(CACHE_CONTROL, "no-cache")
    } else {
        response.header(CONTENT_TYPE, "application/json")
    };
    let body = if sse && output_stream {
        let chunks = stream::try_unfold((upstream, codec), |(mut source, mut codec)| async move {
            while !codec.complete() {
                if let Codec::Cross(t) = &mut codec
                    && t.take_error().is_err()
                {
                    return Err(io::Error::other("invalid or failed provider event"));
                }
                let Some(bytes) = source
                    .chunk()
                    .await
                    .map_err(|_| io::Error::other("provider read failed"))?
                else {
                    return Err(io::Error::other("provider ended before terminal event"));
                };
                let out = codec
                    .push(&bytes)
                    .map_err(|_| io::Error::other("invalid or failed provider event"))?;
                if !out.is_empty() {
                    return Ok(Some((out, (source, codec))));
                }
            }
            Ok(None)
        });
        Body::from_stream(chunks)
    } else {
        let bytes = if sse {
            collect(&mut upstream, &mut codec).await
        } else {
            whole(&mut upstream, first, &mut codec).await
        };
        match bytes {
            Ok(bytes) => Body::from(bytes),
            Err(_) => {
                return error(
                    StatusCode::BAD_GATEWAY,
                    "invalid or incomplete provider response",
                );
            }
        }
    };
    response.body(body).expect("static response headers")
}

async fn collect(source: &mut reqwest::Response, codec: &mut Codec) -> Result<Vec<u8>, Error> {
    while let Some(bytes) = source.chunk().await.map_err(|_| Error::Interrupted)? {
        let out = codec.push(&bytes)?;
        if codec.complete() {
            return Ok(out);
        }
    }
    Err(Error::Interrupted)
}

async fn whole(
    source: &mut reqwest::Response,
    first: Option<Bytes>,
    codec: &mut Codec,
) -> Result<Vec<u8>, Error> {
    let mut body = first.map(|b| b.to_vec()).unwrap_or_default();
    while let Some(bytes) = source.chunk().await.map_err(|_| Error::Interrupted)? {
        if body.len() + bytes.len() > moepie_protocol::reply::LIMIT {
            return Err(Error::Limit);
        }
        body.extend_from_slice(&bytes);
    }
    codec.whole(&body)
}

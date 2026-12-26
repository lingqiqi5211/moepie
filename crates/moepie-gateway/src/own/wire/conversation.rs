//! The response body owns the Chat stream. Dropping it also drops admission,
//! accounting and the upstream body, without a detached forwarding task.
use super::*;
use axum::{
    body::{Body, to_bytes},
    http::header,
};
use futures_util::{StreamExt, stream};
use moepie_core::clock::Clock;
use moepie_protocol::reply::LIMIT;
use ollama::Writer;
use std::io;

struct Prepared {
    gateway: Gateway,
    headers: axum::http::HeaderMap,
    forward: ollama::Forward,
    restricted: bool,
}
impl Input {
    pub(super) async fn conversation(self) -> Response {
        let Prepared {
            gateway,
            headers,
            forward,
            restricted,
        } = match tokio::task::spawn_blocking(move || self.prepare()).await {
            Ok(Ok(prepared)) => prepared,
            Ok(Err(response)) => return *response,
            Err(_) => return unavailable(),
        };
        let clock = gateway.services().clock.clone();
        let response = crate::chat::forward(gateway, headers, Ok(forward.body.into())).await;
        adapt(response, forward.reply, clock, restricted).await
    }
    fn prepare(self) -> Result<Prepared, Box<Response>> {
        let frame = self.host.gateway.pin();
        let req = axum::http::Request::from_parts(self.parts, self.bytes.as_ref());
        let call = Call::authenticated(&req, &self.caller);
        let mode = if req.uri().path() == "/api/chat" {
            ollama::Mode::Chat
        } else {
            ollama::Mode::Generate
        };
        let forward = catalog::with_inventory(&frame, self.now, |inv| {
            ollama::prepare(call, inv, mode, self.now)
        })?;
        let restricted = call.held().is_some();
        let (parts, _) = req.into_parts();
        let mut headers = parts.headers;
        headers.remove(header::CONTENT_ENCODING);
        headers.remove(header::CONTENT_LENGTH);
        headers.remove(header::ACCEPT_ENCODING);
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json"),
        );
        let mut gateway = self.host.gateway.clone();
        gateway.endpoint = match mode {
            ollama::Mode::Chat => "/api/chat",
            ollama::Mode::Generate => "/api/generate",
        };
        gateway.caller = self.caller.agent.into();
        gateway.identity = self.caller.who;
        gateway.source = Arc::new(move || frame.clone());
        Ok(Prepared {
            gateway,
            headers,
            forward,
            restricted,
        })
    }
}

async fn adapt(
    response: Response,
    writer: Writer,
    clock: Arc<dyn Clock>,
    restricted: bool,
) -> Response {
    let (parts, body) = response.into_parts();
    if !parts.status.is_success() {
        let error = to_bytes(body, 1 << 20)
            .await
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        let message = error
            .as_ref()
            .and_then(|v| v["error"]["message"].as_str())
            .unwrap_or("chat request failed");
        return Writer::failure(parts.status, &parts.headers, message, restricted);
    }
    let content = [(header::CONTENT_TYPE, writer.content_type())];
    if parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|s| s.to_str().ok())
        .is_some_and(|s| s.starts_with("text/event-stream"))
    {
        return (content, lines(body, writer, clock)).into_response();
    }
    let body = to_bytes(body, LIMIT).await.ok();
    blocking(
        move || match body.and_then(|b| writer.whole(&b, clock.now()).ok()) {
            Some(bytes) => (content, bytes).into_response(),
            None => Writer::failure(
                StatusCode::BAD_GATEWAY,
                &parts.headers,
                "chat request failed",
                restricted,
            ),
        },
    )
    .await
}

fn lines(body: Body, writer: Writer, clock: Arc<dyn Clock>) -> Body {
    let state = (body.into_data_stream(), Some(writer));
    Body::from_stream(stream::try_unfold(state, move |(mut source, writer)| {
        let clock = clock.clone();
        async move {
            let Some(mut writer) = writer else {
                return Ok::<_, io::Error>(None);
            };
            while let Some(chunk) = source.next().await {
                let bytes = chunk.map_err(io::Error::other)?;
                let out = writer
                    .push(&bytes, clock.now())
                    .map_err(|_| io::ErrorKind::InvalidData)?;
                if !out.is_empty() {
                    return Ok(Some((Bytes::from(out), (source, Some(writer)))));
                }
            }
            let end = writer
                .finish(clock.now())
                .map_err(|_| io::ErrorKind::InvalidData)?;
            Ok(Some((Bytes::from(end), (source, None))))
        }
    }))
}

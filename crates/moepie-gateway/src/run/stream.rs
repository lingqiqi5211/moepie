//! The downstream body owns the outstanding turn after the first comment.
//! No detached task can keep a retry alive after its reader goes away.
use super::*;
use axum::body::{Bytes, to_bytes};
use futures_util::{StreamExt, stream};
use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::reply::Translation;
use tokio::sync::mpsc::Receiver;

pub(crate) async fn opening(
    client: Protocol,
    mut comments: Receiver<Bytes>,
    mut notes: tokio::sync::oneshot::Receiver<axum::http::HeaderMap>,
    mut work: BoxFuture<'static, (Response, String)>,
) -> Response {
    let first = tokio::select! {
        biased;
        b = comments.recv() => match b {Some(b) => b, None => return work.await.0},
        response = &mut work => {
            let Ok(first) = comments.try_recv() else {return response.0};
            work = Box::pin(async move {response});
            first
        }
    };
    let prefix = stream::once(async move { Ok::<_, axum::Error>(first) });
    let body = stream::unfold(Some((comments, work)), move |state| async move {
        let (mut rx, mut task) = state?;
        let (response, model) = tokio::select! {
            biased;
            b = rx.recv() => match b {
                Some(b) => return Some((Body::from(b).into_data_stream(),Some((rx,task)))),
                None => task.await,
            },
            r = &mut task => r,
        };
        let body = if response.status().is_success() {
            response.into_body()
        } else {
            failure(client, &model, response).await
        };
        Some((body.into_data_stream(), None))
    });
    let mut reply = Response::builder()
        .header(CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(prefix.chain(body.flatten())))
        .unwrap();
    if let Ok(headers) = notes.try_recv() {
        reply.headers_mut().extend(headers);
    }
    reply
}
// Keep the original status through selection, cooling and accounting. A
// generic in-band rejection still needs a failed event on a streaming client.
#[derive(Clone)]
pub(super) struct InBand;

pub(super) async fn final_error(ask: &Ask<'_>, reply: Response) -> Response {
    if ask.stream && reply.extensions().get::<InBand>().is_some() {
        let mut stream = Response::builder().header(CONTENT_TYPE, "text/event-stream");
        for name in ["x-magpie-provider", "x-magpie-model"] {
            if let Some(value) = reply.headers().get(name) {
                stream = stream.header(name, value);
            }
        }
        return stream
            .body(failure(ask.protocol, ask.model, reply).await)
            .unwrap();
    }
    reply
}

async fn failure(client: Protocol, model: &str, response: Response) -> Body {
    let status = response.status().as_u16();
    let error = to_bytes(response.into_body(), 64 << 10)
        .await
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    let detail = error
        .as_ref()
        .and_then(|v| v.get("error"))
        .cloned()
        .unwrap_or_else(|| serde_json::json!({"message":"upstream request failed","code":status}));
    let mut out = Vec::new();
    let (id, created) = crate::translate::identity();
    let mut reply = Translation::new(client, client, ReplyMeta::new(model, &id, created), true);
    // No provider frame has reached the client yet. The initial Chat chunk
    // and message_start both identify the requested model, even on failure.
    if matches!(client, Protocol::Chat | Protocol::Messages) {
        reply
            .write_events(vec![ir::Event::Start(String::new())], &mut out)
            .expect("start retains no output");
    }
    reply.failure(&mut out, &detail);
    Body::from(out)
}

//! Run the same Gemini handler for both routes. Adapting its body here also
//! preserves provider selection, request guards and errors before commitment.
use crate::{
    Gateway,
    gemini::{self, GoogleError},
};
use axum::{
    body::{Body, Bytes, to_bytes},
    extract::{Path, State, rejection::BytesRejection},
    http::{
        HeaderMap, StatusCode,
        header::{CACHE_CONTROL, CONTENT_TYPE},
    },
    response::Response,
};
use futures_util::{StreamExt, stream};
use moepie_core::clock::{Clock, SystemClock};
use moepie_protocol::{
    interactions::{self, Reply},
    reply::LIMIT,
};
use std::convert::Infallible;

fn stamp() -> String {
    format!("{:.0}", SystemClock.now())
}

#[utoipa::path(post,path="/v1beta/interactions",operation_id="createInteraction",
    request_body=Object,responses(
        (status=200,description="Stateless interaction with steps, or incremental Interactions events",content((Object="application/json"),(String="text/event-stream"))),
        (status=400,description="Invalid input or unsupported stored interactions, agents or background work",body=GoogleError),
        (status=403,description="Local access required",body=GoogleError),
        (status=404,description="Unknown model",body=GoogleError),
        (status=408,description="No request body progress for 60 seconds",body=GoogleError),
        (status=413,description="Request exceeds 512 MiB",body=GoogleError),
        (status=415,description="Unsupported media type",body=GoogleError),
        (status="default",description="Upstream error",body=GoogleError)
))]
pub(super) async fn create(
    state: State<Gateway>,
    headers: HeaderMap,
    bytes: Result<Bytes, BytesRejection>,
) -> Response {
    let data = match bytes {
        Ok(b) => b,
        Err(e) => return gemini::error(e.status(), "cannot read request body".into()),
    };
    let mut req = match interactions::request(&data) {
        Ok(r) => r,
        Err(msg) => return gemini::error(StatusCode::BAD_REQUEST, msg),
    };
    let method = if req.stream {
        "streamGenerateContent"
    } else {
        "generateContent"
    };
    let path = format!("{}:{method}", req.target());
    let mut reply = Reply::new(&req, stamp(), crate::translate::identity().0);
    let response = gemini::call(
        state,
        Path(path),
        headers,
        Ok(std::mem::take(&mut req.body).into()),
    )
    .await;
    if !response.status().is_success() {
        return response;
    }
    let sse = response
        .headers()
        .get(CONTENT_TYPE)
        .is_some_and(|m| m.as_bytes().starts_with(b"text/event-stream"));
    let input = response.into_body();
    if req.stream && sse {
        return events(relay(input, reply));
    }
    // A relay may answer a streaming request with one JSON object.
    let bad = || {
        gemini::error(
            StatusCode::BAD_GATEWAY,
            "invalid or incomplete provider response".into(),
        )
    };
    let Ok(bytes) = to_bytes(input, LIMIT).await else {
        return bad();
    };
    let mut out = if req.stream {
        reply.begin()
    } else {
        Vec::new()
    };
    if reply.json(&bytes, &mut out).is_err() || reply.failed() {
        return bad();
    }
    reply.finish(&stamp(), &mut out);
    if req.stream {
        events(Body::from(out))
    } else {
        Response::builder()
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(out))
            .expect("JSON response")
    }
}

fn events(body: Body) -> Response {
    Response::builder()
        .header(CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(CACHE_CONTROL, "no-cache")
        .header("x-accel-buffering", "no")
        .body(body)
        .expect("Interactions stream")
}

fn relay(body: Body, reply: Reply) -> Body {
    let first = stream::iter([Ok::<_, Infallible>(reply.begin())]);
    // No reader task. Dropping the client body drops the pending Gemini read.
    let rest = stream::unfold(Some((body.into_data_stream(), reply)), |state| async move {
        let (mut source, mut reply) = state?;
        let mut out = Vec::new();
        loop {
            let chunk = source.next().await.transpose();
            let done = match chunk {
                Ok(b) if reply.read(b.as_deref(), &mut out).is_ok() => {
                    if b.is_none() {
                        reply.finish(&stamp(), &mut out);
                    }
                    b.is_none() || reply.failed()
                }
                _ => {
                    reply.fail(&mut out, "the reply ended before it was complete");
                    true
                }
            };
            if done || !out.is_empty() {
                return Some((Ok(out), (!done).then_some((source, reply))));
            }
        }
    });
    Body::from_stream(first.chain(rest))
}

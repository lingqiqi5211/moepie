use crate::{diagnostics, prepare::Delivery, send::SendError, translate};
use axum::{http::StatusCode, response::Response};
use moepie_protocol::Protocol;

pub(super) async fn finish(
    upstream: Result<reqwest::Response, SendError>,
    p: Delivery<'_>,
    ask: &crate::chat::Ask<'_>,
) -> Response {
    let client = ask.protocol;
    let error = |status, message| crate::failure(status, message, client);
    let provider = p.provider;
    let upstream = match upstream {
        Ok(r) => r,
        Err(SendError::Timeout) => return error(StatusCode::GATEWAY_TIMEOUT, "provider timed out"),
        Err(SendError::Transport) => {
            return error(StatusCode::BAD_GATEWAY, "cannot reach provider");
        }
        Err(SendError::Refusal(status, detail, delay)) => {
            return diagnostics::reject(status, *detail, delay, client);
        }
    };
    let status = upstream.status();
    if status.is_client_error() || status.is_server_error() {
        return crate::diagnostics::rejected(upstream, provider.key(), client).await;
    }
    if !status.is_success() {
        return error(StatusCode::BAD_GATEWAY, "unexpected provider status");
    }
    let received = translate::receive(upstream, ask, p.dest, (p.tools, p.repairs), provider).await;
    let response = match received {
        Ok(reply) => reply.write(provider, None, p.recall).await,
        Err(e) => translate::rejected(e, provider, client, false),
    };
    let native = (client == Protocol::Responses && p.dest == client).then_some(provider.as_ref());
    match p.pending {
        Some(keep) => keep.capture(response, native),
        None => response,
    }
}

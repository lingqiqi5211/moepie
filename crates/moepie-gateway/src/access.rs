//! Adapters between the outer guard, JSON intake and model handlers.
use crate::{Gateway, body::Reader, guard::Caller};
use axum::{
    extract::{FromRequestParts, Request, State},
    http::{HeaderValue, StatusCode, request::Parts},
    middleware::Next,
    response::Response,
};
use moepie_protocol::Protocol;

pub(super) use crate::body::LIMIT as BODY_LIMIT;

impl FromRequestParts<Gateway> for Gateway {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, state: &Self) -> Result<Self, Self::Rejection> {
        let caller = parts
            .extensions
            .get::<Caller>()
            .ok_or(StatusCode::FORBIDDEN)?;
        Ok(state.for_caller(caller))
    }
}
impl Gateway {
    pub(crate) fn for_caller(&self, caller: &Caller) -> Self {
        let mut gateway = self.with_caller(
            &caller.agent,
            &caller.trail,
            caller.remote_headers(&self.hostname),
        );
        gateway.identity.clone_from(&caller.who);
        gateway
    }
}

pub(super) fn protocol(path: &str) -> Protocol {
    match path {
        crate::MESSAGES | crate::SHORT_MESSAGES | crate::COUNT => Protocol::Messages,
        crate::INTERACTIONS | "/v1beta/models" => Protocol::Gemini,
        path if path.starts_with("/v1beta/models/") => Protocol::Gemini,
        _ => Protocol::Chat,
    }
}

pub(super) async fn intake(State(reader): State<Reader>, req: Request, next: Next) -> Response {
    let client = protocol(req.uri().path());
    match reader.prepare(req).await {
        Ok((req, _retained)) => next.run(req).await,
        Err(error) => {
            let (status, message) = error.detail();
            let mut response = crate::failure(status, message, client);
            response
                .headers_mut()
                .insert("connection", HeaderValue::from_static("close"));
            response
        }
    }
}

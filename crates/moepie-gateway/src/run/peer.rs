//! A hop is random per listener and independent of the display name in Via.
use super::*;
use crate::send::SendError;
use axum::http::{HeaderMap, HeaderValue};
use ring::rand::{SecureRandom, SystemRandom};
const TRAIL: &str = "x-moepie-trail";
const STYLE: &str = "x-magpie-response-model";

pub(crate) fn instance() -> String {
    let mut bytes = [0; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("gateway instance id");
    format!("{:032x}", u128::from_be_bytes(bytes))
}
pub(crate) fn looped(protocol: Protocol) -> Response {
    crate::failure(
        StatusCode::LOOP_DETECTED,
        "gateway forwarding loop",
        protocol,
    )
}
impl Gateway {
    /// Caller already validated the trail and removed relay headers at intake.
    #[doc(hidden)]
    pub fn with_caller(&self, agent: &str, trail: &[String], headers: HeaderMap) -> Self {
        Self {
            caller: agent.into(),
            trail: trail.join(",").into(),
            relay: Arc::new(headers),
            ..self.clone()
        }
    }
    pub(super) fn full_trail(&self, c: &Candidate) -> bool {
        c.provider.is_remote() && self.trail.split(',').count() >= 32
    }
    pub(super) fn returning(&self) -> bool {
        self.trail
            .split(',')
            .any(|hop| hop == self.listener.instance)
    }
}
#[derive(Clone, Copy)]
pub(crate) struct Peer<'a> {
    pub(super) candidate: &'a Candidate,
    pub(super) gateway: &'a Gateway,
    pub(super) session: &'a Session,
    pub(super) agent: &'a str,
}
impl Peer<'_> {
    pub(crate) fn prepare(&self, request: &mut reqwest::Request) -> Result<(), SendError> {
        let key = match &self.candidate.credential {
            Credential::Key(k) => Some(k),
            Credential::None => None,
            Credential::Account { .. } => return Err(SendError::Transport),
        };
        self.candidate
            .provider
            .prepare_remote(request, key, self.session.conversation())
            .map_err(|_| SendError::Transport)?;
        let h = request.headers_mut();
        let g = self.gateway;
        let hops = if g.trail.is_empty() {
            g.listener.instance.clone()
        } else {
            format!("{},{}", g.trail, g.listener.instance)
        };
        h.extend(g.relay.as_ref().clone());
        h.insert(
            "user-agent",
            HeaderValue::from_static(concat!("magpie/", env!("CARGO_PKG_VERSION"))),
        );
        h.insert(
            "x-magpie-agent",
            HeaderValue::from_str(self.agent).map_err(|_| SendError::Transport)?,
        );
        h.insert(STYLE, HeaderValue::from_static("vendor"));
        h.insert(
            TRAIL,
            HeaderValue::from_str(&hops).map_err(|_| SendError::Transport)?,
        );
        Ok(())
    }
}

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
    /// The guarded host supplies only Caller::remote_headers and Caller::trail.
    /// The local-only router still receives the trail on the original request.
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
    pub(super) fn check_hops(
        &mut self,
        headers: &HeaderMap,
        protocol: Protocol,
    ) -> Result<(), Box<Response>> {
        let invalid = || {
            Box::new(crate::failure(
                StatusCode::FORBIDDEN,
                "invalid forwarding trail",
                protocol,
            ))
        };
        let mut fields = headers.get_all(TRAIL).iter();
        if let Some(value) = fields.next() {
            if fields.next().is_some() || !self.trail.is_empty() {
                return Err(invalid());
            }
            let raw = value.to_str().map_err(|_| invalid())?;
            if raw.is_empty() || raw.len() > 32 * 66 {
                return Err(invalid());
            }
            self.trail = raw.into();
        }
        if self.trail.is_empty() {
            return Ok(());
        }
        for (i, part) in self.trail.split(',').enumerate() {
            let hop = part.trim();
            if hop.is_empty()
                || hop.len() > 64
                || !hop
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return Err(invalid());
            }
            if hop == self.listener.instance || i >= 32 {
                return Err(Box::new(looped(protocol)));
            }
        }
        Ok(())
    }
}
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

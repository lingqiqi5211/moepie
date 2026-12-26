//! Stage 1 decisions for the Codex backend. The listener supplies the checked
//! request and resolves the requested model once. Never fall through on denial.
use super::upstream::{PIN, api_key, relay_url};
use axum::http::{HeaderMap, Method, StatusCode, header};

pub const PREFIX: &str = "/backend-api/codex";
#[derive(Debug, PartialEq, Eq)]
pub enum Endpoint<'a> {
    Socket,
    Models,
    Search,
    Responses,
    Compact,
    Relay(&'a str),
}
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal(pub StatusCode, pub &'static str);

/// Call before reading the body. Only `Socket` may reach the existing handshake.
pub fn endpoint<'a>(
    method: &Method,
    path: &'a str,
    headers: &HeaderMap,
) -> Result<Endpoint<'a>, Refusal> {
    let rest = path
        .strip_prefix(PREFIX)
        .filter(|s| s.starts_with('/'))
        .ok_or(Refusal(StatusCode::NOT_FOUND, "Unknown Codex path"))?;
    if method == Method::GET
        && headers
            .get(header::UPGRADE)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
    {
        return match rest {
            "/responses" => Ok(Endpoint::Socket),
            _ => Err(Refusal(
                StatusCode::UPGRADE_REQUIRED,
                "magpie serves a WebSocket on /backend-api/codex/responses alone",
            )),
        };
    }
    Ok(match (method, rest) {
        (&Method::GET, "/models") => Endpoint::Models,
        (&Method::POST, "/alpha/search") => Endpoint::Search,
        (&Method::POST, "/responses") => Endpoint::Responses,
        (&Method::POST, "/responses/compact") => Endpoint::Compact,
        _ => {
            relay_url(rest, headers)
                .map_err(|_| Refusal(StatusCode::BAD_REQUEST, "Invalid Codex path"))?;
            Endpoint::Relay(rest)
        }
    })
}
#[derive(Default)]
pub struct Pool<'a> {
    pub signed_in: &'a str,
    pub resolved: bool,
    pub alternatives: bool,
    pub capped: bool,
    pub held_known: bool,
    pub restricted: bool,
    pub checkpoint: bool,
    pub disabled: bool,
    pub masked_route: Option<&'a str>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// Pass the named model through ordinary access checks and planning.
    Plan(String),
    /// Select a permitted reader before dispatching the native endpoint.
    Compact,
    Relay,
}
fn present(h: &HeaderMap, name: &str) -> bool {
    h.get(name).is_some_and(|v| !v.is_empty())
}
impl Pool<'_> {
    fn accounts(&self, h: &HeaderMap) -> bool {
        self.restricted
            || self.resolved
                && (self.capped
                    || self.alternatives
                    || present(h, PIN)
                    || self.held_known
                        && h.get("chatgpt-account-id")
                            .is_none_or(|v| v.is_empty() || v == self.signed_in))
    }
    /// Only for the three POST inference endpoints, after canonicalization.
    /// Search runs its own handler when `Plan` is returned.
    pub fn decide(
        &self,
        path: Endpoint<'_>,
        h: &HeaderMap,
        model: &str,
    ) -> Result<Decision, Refusal> {
        let search = path == Endpoint::Search;
        let compact = path == Endpoint::Compact;
        if !matches!(
            path,
            Endpoint::Responses | Endpoint::Search | Endpoint::Compact
        ) {
            return Err(Refusal(
                StatusCode::BAD_REQUEST,
                "Expected an inference endpoint",
            ));
        }
        if model.is_empty() {
            return if search {
                Ok(Decision::Relay)
            } else {
                Err(Refusal(
                    StatusCode::BAD_REQUEST,
                    "invalid request: model must be a nonempty string",
                ))
            };
        }
        if model.contains('/') {
            if compact {
                return Err(Refusal(
                    StatusCode::BAD_REQUEST,
                    "/responses/compact is not supported for Magpie models; use a compaction_trigger on /responses",
                ));
            }
            return Ok(Decision::Plan(model.into()));
        }
        if !search && self.disabled {
            return Err(Refusal(
                StatusCode::FORBIDDEN,
                "This Codex model is disabled",
            ));
        }
        if compact {
            return Ok(Decision::Compact);
        }
        if !api_key(h) && (self.accounts(h) || !search && self.checkpoint && self.resolved) {
            return Ok(Decision::Plan(format!("codex/{model}")));
        }
        if !search {
            if let Some(to) = self.masked_route {
                return Ok(Decision::Plan(to.into()));
            }
            if present(h, PIN) {
                return Err(Refusal(
                    StatusCode::BAD_REQUEST,
                    "X-Magpie-Account requires an enabled Codex account",
                ));
            }
        }
        Ok(Decision::Relay)
    }
}

/// The host first filters key holds, pins and checkpoint readers. For a paused
/// sign-in, prefer a ready spare, then resting, then revoked in plan order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Availability {
    Ready,
    Resting,
    Revoked,
}
pub fn spare(h: &HeaderMap, paused: bool, choices: &[Availability]) -> Option<usize> {
    if !paused || api_key(h) || present(h, PIN) {
        return None;
    }
    choices
        .iter()
        .enumerate()
        .min_by_key(|(_, s)| *s)
        .map(|(i, _)| i)
}

/// Local-only rescue of an old /v1 thread. `claimed` also covers disabled
/// models, groups and auto stand-ins. No login is read by this adapter.
#[derive(Default)]
pub struct Rescue {
    pub local_codex: bool,
    pub claimed: bool,
    pub restricted: bool,
    pub known_native: bool,
}
impl Rescue {
    pub fn permits(&self, model: &str) -> bool {
        self.local_codex
            && !model.is_empty()
            && !model.contains('/')
            && !self.claimed
            && !self.restricted
            && self.known_native
    }
}
/// Inference pass-through while the gateway is unavailable. The listener
/// enforces a loopback host, absence of Origin and HTTP only before reading.
pub fn relay_allowed(h: &HeaderMap, model: &str, masking: bool) -> Result<(), Refusal> {
    let reason = if model.contains('/') {
        "Open magpie to use a routed model"
    } else if present(h, PIN) {
        "Open magpie to use a pinned account"
    } else if masking {
        "This turn cannot be sent unmasked. Open magpie to continue"
    } else {
        return Ok(());
    };
    Err(Refusal(StatusCode::BAD_REQUEST, reason))
}

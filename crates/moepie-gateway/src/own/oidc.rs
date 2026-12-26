//! A trusted adapter verifies signatures. The exchange owns policy, replay
//! protection, throttling and issuance. Never accept claims from the body.
use super::{Call, keys};
use crate::guard::throttle::Throttle;
use axum::{http::StatusCode, response::Response};
use moepie_core::{
    access::{MAX_TTL, MIN_TTL},
    clock::Timestamp,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Mutex, time::Duration};
use tokio::time::Instant;

/// Return claims only after verifying RS256 with the configured issuer's
/// signing key, including an exact discovery issuer and a secure JWKS URL.
pub trait Provider {
    fn verify_rs256(&self, bearer: &str, issuer: &str) -> Option<Value>;
}
/// Trusted, prevalidated rules. Claim patterns are compiled by the rule
/// loader with path.Match semantics. Absent and non-scalar claims fail closed.
pub struct Rule<'a> {
    pub issuer: &'a str,
    pub audience: &'a str,
    pub parent: &'a str,
    pub lifetime: Duration,
    pub claims: &'a [Claim<'a>],
}
pub struct Claim<'a> {
    pub name: &'a str,
    pub accepts: &'a dyn Fn(&str) -> bool,
}
#[derive(Default)]
pub struct Replay(Mutex<HashMap<[u8; 32], i64>>);
impl Replay {
    fn claim(&self, iss: &str, id: &str, expiry: i64, now: i64) -> Result<(), StatusCode> {
        let hash = Sha256::new()
            .chain_update(iss)
            .chain_update([0])
            .chain_update(id)
            .finalize()
            .into();
        let mut used = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if used.get(&hash).is_some_and(|end| *end > now) {
            return Err(StatusCode::UNAUTHORIZED);
        }
        if used.len() >= 16384 {
            used.retain(|_, end| *end > now);
            if used.len() >= 16384 {
                return Err(StatusCode::SERVICE_UNAVAILABLE);
            }
        }
        used.insert(hash, expiry);
        Ok(())
    }
}
pub struct Exchange<'a> {
    pub provider: &'a dyn Provider,
    pub rules: &'a [Rule<'a>],
    pub replay: &'a Replay,
    pub throttle: &'a Throttle,
    pub instant: Instant,
}
fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(_) | Value::Bool(_) => Some(v.to_string()),
        _ => None,
    }
}
fn label(c: &Value) -> String {
    let get = |k: &str| scalar(&c[k]).unwrap_or_default();
    let mut s = get("repository");
    if s.is_empty() {
        s = get("sub")
    } else {
        let branch = get("ref");
        if !branch.is_empty() {
            let branch = branch.strip_prefix("refs/heads/").unwrap_or(&branch);
            s.push('@');
            s.push_str(branch.strip_prefix("refs/").unwrap_or(branch));
        }
        let run = get("run_id");
        if !run.is_empty() {
            s.push_str(&format!(" (run {run})"))
        }
    }
    let s = s.replace(|c: char| c.is_control(), " ");
    if s.trim().is_empty() {
        return "OIDC".into();
    }
    if s.chars().count() > 120 {
        return s.chars().take(119).chain(['…']).collect();
    }
    s
}
fn valid(rule: &Rule<'_>, c: &Value, now: i64) -> Option<i64> {
    if c["iss"].as_str()?.trim_end_matches('/') != rule.issuer {
        return None;
    }
    let epoch = |v: &Value| v.as_f64().map(|x| x as i64);
    let end = epoch(&c["exp"])?.checked_add(60)?;
    if now >= end
        || ["nbf", "iat"].iter().any(|&k| {
            c.get(k)
                .is_some_and(|v| epoch(v).is_none_or(|t| t > now + 60))
        })
    {
        return None;
    }
    let aud = &c["aud"];
    if aud != rule.audience
        && !aud
            .as_array()
            .is_some_and(|a| a.iter().any(|s| s == rule.audience))
    {
        return None;
    }
    for claim in rule.claims {
        if !(claim.accepts)(&scalar(&c[claim.name])?) {
            return None;
        }
    }
    Some(end)
}
impl<'a> Exchange<'a> {
    fn authorize(&self, call: Call<'_>, now: Timestamp) -> Result<(&Rule<'a>, String), StatusCode> {
        let auth = call.header("authorization");
        let (prefix, token) = auth
            .trim()
            .split_once(' ')
            .ok_or(StatusCode::UNAUTHORIZED)?;
        let token = token.trim();
        if !prefix.eq_ignore_ascii_case("bearer")
            || token.is_empty()
            || token.len() > 65536
            || call
                .request
                .headers()
                .get_all("authorization")
                .iter()
                .count()
                != 1
        {
            return Err(StatusCode::UNAUTHORIZED);
        }
        let now = now.as_second();
        let mut verified = HashMap::new();
        for rule in self.rules {
            if !rule.issuer.starts_with("https://")
                || rule.audience.is_empty()
                || rule.claims.is_empty()
                || !(MIN_TTL..=MAX_TTL).contains(&rule.lifetime)
            {
                continue;
            }
            let saved = verified
                .entry(rule.issuer)
                .or_insert_with(|| self.provider.verify_rs256(token, rule.issuer));
            let Some(c) = saved.as_ref() else { continue };
            let Some(end) = valid(rule, c, now) else {
                continue;
            };
            if let Some(jti) = c.get("jti") {
                let id = scalar(jti).ok_or(StatusCode::UNAUTHORIZED)?;
                if !id.is_empty() {
                    self.replay.claim(rule.issuer, &id, end, now)?;
                }
            }
            return Ok((rule, label(c)));
        }
        Err(StatusCode::UNAUTHORIZED)
    }
}
pub fn issue(call: Call<'_>, data: &keys::Data<'_>, exchange: &Exchange<'_>) -> Response {
    if let Some(r) = keys::oversized(call) {
        return r;
    }
    let result = exchange.authorize(call, data.now);
    let Ok((rule, name)) = result else {
        if matches!(result, Err(StatusCode::SERVICE_UNAVAILABLE)) {
            return super::unavailable();
        }
        if !call.local
            && let Some(retry) = exchange.throttle.failed(exchange.instant)
        {
            let mut reply = crate::error(
                StatusCode::TOO_MANY_REQUESTS,
                "too many failed authentications",
            );
            reply.headers_mut().insert("retry-after", retry.into());
            return reply;
        }
        return crate::error(StatusCode::UNAUTHORIZED, "OIDC authentication failed");
    };
    keys::exchange(call, data, rule.parent, name, rule.lifetime)
}

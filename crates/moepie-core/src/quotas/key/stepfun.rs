use super::{Card, Failure, number, percent, text, time};
use crate::{
    clock::{Clock, Timestamp},
    fs_store::StateFile,
    providers::ProviderSettings,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Method, Request, Url, header};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path, sync::Arc};

pub const TAG: &str = "plan stepfun-session";
pub const RENEW: &str = "/passport/proto.api.passport.v1.PassportService/RefreshToken";
pub const WINDOWS: &str = "/api/step.openapi.devcenter.Dashboard/QueryStepPlanRateLimit";
pub const STATUS: &str = "/api/step.openapi.devcenter.Dashboard/GetStepPlanStatus";

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    access: String,
    refresh: String,
    web_id: String,
    account: String,
}

pub struct Sessions(StateFile<BTreeMap<String, Session>>);
impl Sessions {
    pub fn new(root: &Path, clock: Arc<dyn Clock>) -> Self {
        Self(StateFile::new(root.join("stepfun-auth.json"), clock))
    }
    pub fn read(&self, id: &str, site: &str) -> Result<Option<Session>, Failure> {
        if let Some(state) = self.0.read().map_err(|_| Failure::Temporary)? {
            if state.problem.is_some() {
                return Err(Failure::Temporary);
            }
            return Ok(state
                .value
                .get(id)
                .or_else(|| state.value.get(site))
                .cloned());
        }
        Ok(None)
    }
    pub fn save(&self, old: &Session, next: &Session) -> Result<(), Failure> {
        self.0
            .update(|map| {
                let mut current = false;
                for row in map.values_mut() {
                    if row.refresh == old.refresh
                        && row.access == old.access
                        && row.account == old.account
                    {
                        *row = next.clone();
                        current = true;
                    }
                }
                current
            })
            .map_err(|_| Failure::Temporary)?
            .then_some(())
            .ok_or(Failure::Unauthorized)
    }
}

pub fn site(p: &ProviderSettings) -> Option<&'static str> {
    [
        &p.endpoints.chat,
        &p.endpoints.responses,
        &p.endpoints.anthropic,
    ]
    .into_iter()
    .flatten()
    .filter_map(|base| Url::parse(base).ok())
    .find_map(|url| moepie_protocol::vendor::stepfun_site(url.host_str()?))
}

impl Session {
    pub fn expiring(&self, now: Timestamp) -> bool {
        claims(&self.access)
            .and_then(|c| c["exp"].as_i64())
            .is_none_or(|at| at <= now.as_second() + 300)
    }
    pub fn renewed(&self, body: &Value) -> Result<Self, Failure> {
        let access = text(&body["accessToken"]["raw"]);
        let claims = claims(access).ok_or(Failure::Unauthorized)?;
        let id = &claims["oasis_id"];
        let account = id
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| id.to_string());
        if claims["activated"].as_bool() != Some(true) || account != self.account {
            return Err(Failure::Unauthorized);
        }
        let refresh = text(&body["refreshToken"]["raw"]);
        Ok(Self {
            access: access.into(),
            refresh: if refresh.is_empty() {
                self.refresh.clone()
            } else {
                refresh.into()
            },
            ..self.clone()
        })
    }
    pub fn request(&self, site: &str, path: &str) -> Result<Request, Failure> {
        let (host, app) =
            moepie_protocol::vendor::stepfun_platform(site).ok_or(Failure::Unavailable)?;
        if ![RENEW, WINDOWS, STATUS].contains(&path)
            || self.access.is_empty()
            || self.refresh.is_empty()
            || [&self.access, &self.refresh].into_iter().any(|s| {
                !s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'='))
            })
        {
            return Err(Failure::Unauthorized);
        }
        let mut req = Request::new(
            Method::POST,
            Url::parse(&format!("https://{host}{path}")).map_err(|_| Failure::Unavailable)?,
        );
        for (name, value) in [
            ("content-type", "application/json"),
            ("connect-protocol-version", "1"),
            ("oasis-appid", app),
            ("oasis-platform", "web"),
            ("oasis-webid", self.web_id.as_str()),
        ] {
            req.headers_mut().insert(
                name,
                header::HeaderValue::from_str(value).map_err(|_| Failure::Unavailable)?,
            );
        }
        let mut cookie = header::HeaderValue::from_str(&format!(
            "Oasis-Token={}...{}",
            self.access, self.refresh
        ))
        .map_err(|_| Failure::Unauthorized)?;
        cookie.set_sensitive(true);
        req.headers_mut().insert(header::COOKIE, cookie);
        *req.body_mut() = Some("{}".into());
        Ok(req)
    }
    pub fn redact(&self, card: &mut Card) {
        if [&self.access, &self.refresh, &self.web_id, &self.account]
            .into_iter()
            .any(|secret| !secret.is_empty() && card.plan.contains(secret))
        {
            card.plan = "Step Plan".into();
        }
    }
}

fn claims(raw: &str) -> Option<Value> {
    let (header, tail) = raw.split_once('.')?;
    let (payload, signature) = tail.split_once('.')?;
    if header.is_empty() || signature.is_empty() || raw.len() > 16384 {
        return None;
    }
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?).ok()
}

pub fn card(usage: &Value, status: &Value) -> Result<Card, Failure> {
    let credits = &usage["plan_credit_rate_limit"];
    let fields = [
        (
            "5 hours",
            5,
            &usage["five_hour_usage_left_rate"],
            &usage["five_hour_usage_reset_time"],
            false,
        ),
        (
            "7 days",
            168,
            &usage["weekly_usage_left_rate"],
            &usage["weekly_usage_reset_time"],
            false,
        ),
        (
            "Credits",
            0,
            &credits["subscription_credit_left_rate"],
            &credits["subscription_credit_reset_time"],
            credits["credit_buckets"]
                .as_array()
                .is_some_and(|r| !r.is_empty()),
        ),
    ];
    let windows: Vec<_> = fields
        .into_iter()
        .filter_map(|(name, hours, left, reset, resetless)| {
            let reset = time(reset);
            if reset.is_none() && !resetless {
                return None;
            }
            let left = number(left)?;
            let used = 100. - if left > 1. { left } else { left * 100. };
            Some(percent(name, used, hours, reset))
        })
        .collect();
    let sub = &status["subscription"];
    let name = text(&sub["name"]);
    if windows.is_empty() && name.is_empty() {
        return Err(Failure::Unavailable);
    }
    let renew = sub["auto_renew"]
        .as_bool()
        .or_else(|| text(&sub["auto_renew"]).parse().ok());
    Ok(Card {
        kind: "plan".into(),
        plan: if name.is_empty() {
            "Step Plan".into()
        } else {
            name.into()
        },
        until: time(&sub["expired_at"]),
        renew: renew.map_or("", |r| if r { "auto" } else { "off" }).into(),
        windows,
        ..Card::default()
    })
}

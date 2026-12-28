//! Identity is derived from the credential, never from a display suffix.
use super::*;
use crate::logins::{Connection, Observed, Secret, Workspace};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use moepie_protocol::vendor::CODEX_CLAIMS;
use serde_json::{Value, json, value::to_raw_value};
use sha2::{Digest, Sha256};

pub fn challenge(verifier: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier))
}
fn claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?.trim_end_matches('=');
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("").trim()
}
fn valid(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)
}

pub struct Auth {
    pub(super) raw: Value,
    pub seat: String,
    pub user: String,
    pub plan: String,
    pub account_id: String,
    pub expires: Option<Timestamp>,
}
impl Auth {
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let raw = serde_json::from_slice(bytes).map_err(|_| Error::Storage)?;
        Self::decode(raw)
    }
    pub(super) fn read_local(bytes: &[u8]) -> Result<Option<Self>, Error> {
        let raw: Value = serde_json::from_slice(bytes).map_err(|_| Error::Storage)?;
        let mode = raw.get("auth_mode");
        if !text(&raw["OPENAI_API_KEY"]).is_empty()
            && mode.is_none_or(|value| matches!(value.as_str(), Some("" | "apikey")))
            && raw["tokens"].is_null()
        {
            return Ok(None);
        }
        Self::decode(raw).map(Some)
    }

    pub(super) fn decode(raw: Value) -> Result<Self, Error> {
        if !text(&raw["OPENAI_API_KEY"]).is_empty()
            || !matches!(text(&raw["auth_mode"]), "" | "chatgpt")
        {
            return Err(Error::Unavailable);
        }
        let tokens = &raw["tokens"];
        let access = text(&tokens["access_token"]);
        let id = claims(text(&tokens["id_token"])).unwrap_or_default();
        let payload = claims(access).unwrap_or_default();
        let email = text(&id["email"]);
        let mut workspace = text(&tokens["account_id"]);
        for candidate in [&id, &payload].map(|v| text(&v[CODEX_CLAIMS]["chatgpt_account_id"])) {
            if !candidate.is_empty() {
                if !workspace.is_empty() && workspace != candidate {
                    return Err(Error::Conflict);
                }
                workspace = candidate;
            }
        }
        if !valid(email) || !valid(workspace) || access.is_empty() {
            return Err(Error::Conflict);
        }
        let plan = text(&id[CODEX_CLAIMS]["chatgpt_plan_type"]);
        let user = match plan {
            "team" | "business" | "edu" | "enterprise" => {
                format!("{email} · {}{}", plan[..1].to_uppercase(), &plan[1..])
            }
            _ => email.to_owned(),
        };
        Ok(Self {
            seat: format!("{}\n{workspace}", email.to_lowercase()),
            account_id: workspace.into(),
            user,
            plan: plan.into(),
            expires: payload["exp"]
                .as_i64()
                .and_then(|s| Timestamp::from_second(s).ok()),
            raw,
        })
    }
    pub fn from_reply(mut tokens: Value, now: Timestamp) -> Result<Self, Error> {
        if text(&tokens["refresh_token"]).is_empty() {
            return Err(Error::Refused);
        }
        let mut raw =
            json!({"auth_mode":"chatgpt","OPENAI_API_KEY":null,"last_refresh":now.to_string()});
        let mut clean = json!({});
        for field in ["id_token", "access_token", "refresh_token", "account_id"] {
            clean[field] = tokens[field].take();
        }
        raw["tokens"] = clean;
        let mut auth = Self::decode(raw)?;
        auth.raw["tokens"]["account_id"] = json!(auth.account_id);
        Ok(auth)
    }
    pub fn rotated(&self, reply: &Value, now: Timestamp) -> Result<Self, Error> {
        if text(&reply["access_token"]).is_empty() {
            return Err(Error::Refused);
        }
        let mut raw = self.raw.clone();
        for field in ["id_token", "access_token", "refresh_token", "account_id"] {
            if !text(&reply[field]).is_empty() {
                raw["tokens"][field] = reply[field].clone();
            }
        }
        raw["last_refresh"] = json!(now.to_string());
        let next = Self::decode(raw)?;
        if next.seat != self.seat {
            return Err(Error::Conflict);
        }
        Ok(next)
    }
    pub fn access(&self) -> Secret {
        Secret(
            text(&self.raw["tokens"]["access_token"])
                .as_bytes()
                .to_vec(),
        )
    }
    pub fn refresh(&self) -> Option<&str> {
        Some(text(&self.raw["tokens"]["refresh_token"])).filter(|v| !v.is_empty())
    }
    pub fn observed(&self) -> Result<Observed, Error> {
        Observed::new(self.seat.clone(), &self.access().0)
    }
    pub fn record(&self) -> Result<Box<RawValue>, Error> {
        to_raw_value(&self.raw).map_err(|_| Error::Storage)
    }
    pub(super) fn hash(&self) -> String {
        let value = self
            .refresh()
            .unwrap_or_else(|| text(&self.raw["tokens"]["access_token"]));
        format!("{:x}", Sha256::digest(value.as_bytes()))
    }
    pub fn connection(&self, now: Timestamp) -> Result<Connection, Error> {
        let fields = json!({"auth":self.raw,"plan":self.plan,"accessOnly":false,"held":false,"home":"","seen":now.to_string()});
        Ok(Connection {
            seat: self.seat.clone(),
            user: self.user.clone(),
            fields: serde_json::from_value(fields).map_err(|_| Error::Storage)?,
        })
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Record {
    pub auth: Option<Value>,
    pub access_only: Option<bool>,
    pub held: Option<bool>,
    pub home: Option<String>,
    pub refused: Option<String>,
}
impl Record {
    pub fn read(row: &SavedLogin) -> Result<Self, Error> {
        serde_json::from_str(row.record.get()).map_err(|_| Error::Storage)
    }
    pub fn auth(&self) -> Result<Auth, Error> {
        Auth::decode(self.auth.clone().ok_or(Error::Conflict)?)
    }
}
pub fn saved_seat(row: &SavedLogin) -> Result<String, Error> {
    let record = Record::read(row)?;
    match record.auth() {
        Ok(auth) => Ok(auth.seat),
        // An opaque legacy row reserves its name and local ID. A new seat
        // cannot take it merely because the email happens to match.
        Err(_) => Ok(format!("legacy:{}", row.login.key.id)),
    }
}
pub fn naming(rows: &[Workspace<'_>], seat: &str, base: &str) -> Result<String, Error> {
    if let Some(existing) = rows.iter().find(|x| x.seat == seat) {
        return Ok(existing.user.into());
    }
    let taken = |name: &str| rows.iter().any(|x| normalized(x.user) == normalized(name));
    if !taken(base)
        && !rows
            .iter()
            .any(|r| legacy::original(r.user).is_some_and(|s| normalized(s) == normalized(base)))
    {
        return Ok(base.into());
    }
    let (_, workspace) = seat.split_once('\n').ok_or(Error::Conflict)?;
    let short: String = workspace.chars().take(8).collect();
    let stem = format!("{base} · {short}");
    if !taken(&stem) {
        return Ok(stem);
    }
    (2..=rows.len() + 2)
        .map(|n| format!("{stem} ({n})"))
        .find(|s| !taken(s))
        .ok_or(Error::Conflict)
}

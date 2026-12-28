//! Ownership is independent of display name and of the rotating credential.

use super::super::{AccountKey, Error, Lapse, Login, SavedLogin, Source};
use crate::{
    clock::Timestamp,
    logins::{self, Connection, Workspace},
};
use serde_json::{Value, json, value::to_raw_value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub(super) const REFUSED: &str =
    "Claude Code could not authenticate this account; sign in again in magpie";
pub(super) const LOGOUT: &str = "Claude Code is no longer signed in; sign in again in magpie";

pub fn sign_in_lost(kind: &str, status: u16, message: &str) -> bool {
    if [
        "OAuth session expired and could not be refreshed",
        "OAuth token revoked",
        "OAuth access token has been revoked",
        "Not logged in · Please run /login",
        "Login expired · Please run /login",
        "Authentication required · Sign in again to continue",
        "Failed to authenticate. API Error: 401",
        "Please run /login · API Error: 401",
        REFUSED,
        LOGOUT,
        "its sign-in is gone; sign in again",
        "sign in to this account again in magpie",
    ]
    .iter()
    .any(|s| message.contains(s))
    {
        return true;
    }
    let lower = message.to_ascii_lowercase();
    kind == "authentication_failed"
        && matches!(status, 0 | 401)
        && !["temporary", "try again", "won't change", "won't help"]
            .iter()
            .any(|s| lower.contains(s))
}

pub(super) fn string<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}

pub(super) fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str, Error> {
    match &v[key] {
        Value::Null => Ok(""),
        Value::String(s) if !s.chars().any(char::is_control) => Ok(s.trim()),
        _ => Err(Error::InvalidData),
    }
}

pub(super) fn token(raw: &str) -> Result<&str, Error> {
    let raw = raw.trim();
    let t = raw
        .strip_prefix("CLAUDE_CODE_OAUTH_TOKEN=")
        .unwrap_or(raw)
        .trim_matches(['\'', '"']);
    if !t.starts_with("sk-ant-oat") || t.len() > 512 || !t.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Error::InvalidData);
    }
    Ok(t)
}

pub(super) fn setup_record(raw: &str) -> Result<Value, Error> {
    let token = token(raw)?;
    let hash = format!("{:x}", Sha256::digest(token));
    Ok(
        json!({"agent":"claude", "user":format!("Claude setup-token {}", &hash[..6]),
        "auth":{"setupToken":token}, "on":true}),
    )
}

pub(super) fn version(auth: &Value) -> Result<String, Error> {
    if let Some(t) = auth.get("setupToken") {
        if auth.get("claudeAiOauth").is_some() {
            return Err(Error::InvalidData);
        }
        let value = t.as_str().ok_or(Error::InvalidData)?;
        if token(value)? != value {
            return Err(Error::InvalidData);
        }
        let digest = format!("{:x}", Sha256::digest(value));
        return Ok(format!("setup-token:{}", &digest[..16]));
    }
    let oauth = &auth["claudeAiOauth"];
    let access = field(oauth, "accessToken")?;
    let refresh = field(oauth, "refreshToken")?;
    if access.is_empty() || (!oauth["expiresAt"].is_null() && !oauth["expiresAt"].is_i64()) {
        return Err(Error::InvalidData);
    }
    Ok(format!(
        "{:x}",
        Sha256::new()
            .chain_update(access)
            .chain_update([0])
            .chain_update(refresh)
            .finalize()
    ))
}

pub(super) fn cleared(auth: &Value) -> bool {
    let oauth = &auth["claudeAiOauth"];
    oauth["refreshToken"] == ""
        && (oauth["accessToken"] == "" || oauth.get("accessToken").is_none())
}

pub(super) fn record(row: &SavedLogin) -> Result<Value, Error> {
    serde_json::from_str(row.record.get()).map_err(|_| Error::InvalidData)
}

pub(super) fn identity(record: &Value) -> Result<String, Error> {
    let auth = &record["auth"];
    if auth.get("setupToken").is_some() {
        return version(auth);
    }
    let profile = &record["profile"];
    let account = field(profile, "accountUuid")?;
    let org = field(profile, "organizationUuid")?;
    let team = matches!(field(record, "plan")?, "team" | "enterprise");
    if account.is_empty() {
        // Older CLI releases sometimes omit accountUuid. A name or an
        // organization alone does not identify a particular member.
        return Ok(format!("legacy:{}\n{org}", version(auth)?));
    }
    let owner = format!("uuid:{account}");
    let workspace = if !org.is_empty() {
        format!("org:{org}")
    } else if team {
        return Err(Error::InvalidData);
    } else {
        "personal".to_string()
    };
    Ok(format!("{owner}\n{workspace}"))
}

/// Called only when the saved and incoming credentials have the same version.
pub(super) fn fills_account_uuid(saved: &Value, incoming: &Value) -> Result<bool, Error> {
    let saved = &saved["profile"];
    let incoming = &incoming["profile"];
    let email = field(saved, "emailAddress")?;
    Ok(field(saved, "accountUuid")?.is_empty()
        && !field(incoming, "accountUuid")?.is_empty()
        && !email.is_empty()
        && email.eq_ignore_ascii_case(field(incoming, "emailAddress")?)
        && field(saved, "organizationUuid")?
            .eq_ignore_ascii_case(field(incoming, "organizationUuid")?))
}

pub fn seat(row: &SavedLogin) -> Result<String, logins::Error> {
    let data = record(row)?;
    identity(&data).or_else(|_| Ok(format!("legacy:{}", row.login.key.id)))
}

pub fn naming(rows: &[Workspace<'_>], incoming: &str, base: &str) -> Result<String, logins::Error> {
    if let Some(row) = rows.iter().find(|r| r.seat == incoming) {
        return Ok(row.user.to_owned());
    }
    if !rows
        .iter()
        .any(|r| r.user.to_lowercase() == base.to_lowercase())
    {
        return Ok(base.to_owned());
    }
    let suffix = format!("{:x}", Sha256::digest(incoming));
    Ok(format!("{base} · {}", &suffix[..8]))
}

pub(super) fn login(auth: Value, profile: Value) -> Result<Value, Error> {
    version(&auth)?;
    let email = field(&profile, "emailAddress")?;
    if email.is_empty() || auth.get("setupToken").is_some() {
        return Err(Error::InvalidData);
    }
    let plan = field(&auth["claudeAiOauth"], "subscriptionType")?;
    let mut user = email.to_owned();
    if matches!(plan, "team" | "enterprise") {
        let mut org = field(&profile, "organizationName")?;
        if org.is_empty() || org.contains(email) {
            org = if plan == "team" { "Team" } else { "Enterprise" };
        }
        user.push_str(" · ");
        user.push_str(org);
    }
    let record =
        json!({"agent":"claude", "user":user, "plan":plan, "profile":profile, "auth":auth});
    identity(&record)?;
    Ok(record)
}

pub(super) fn connection(data: &Value) -> Result<Connection, logins::Error> {
    let mut fields = crate::providers::JsonFields::new();
    for name in ["auth", "profile", "plan", "seen"] {
        if let Some(value) = data.get(name) {
            fields.insert(
                name.into(),
                to_raw_value(value).map_err(|_| logins::Error::Storage)?,
            );
        }
    }
    Ok(Connection {
        seat: identity(data)?,
        user: field(data, "user")?.to_owned(),
        fields,
    })
}

pub(super) fn lapsed(data: &Value) -> bool {
    let Ok(current) = version(&data["auth"]) else {
        return true;
    };
    let refused = string(data, "refused");
    !string(data, "lapsed").is_empty() && (refused.is_empty() || refused == current)
}

/// Only a confirmed owner may use the active directory. Projecting a source
/// never launches a CLI or reads a file while the account writer is locked.
#[derive(Default, PartialEq, Eq)]
pub struct View {
    pub(super) present: bool,
    pub(super) active: Option<AccountKey>,
    pub(super) owner: Option<String>,
}

impl View {
    pub fn present(&self) -> bool {
        self.present
    }
}

impl Source for View {
    fn provider(&self) -> &str {
        "claude"
    }
    fn agent(&self) -> &str {
        "claude"
    }
    fn logins(&self, saved: &[SavedLogin], _: Timestamp) -> Result<Vec<Login>, Error> {
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        let mut stand_in = None;
        let mut best = None;
        let mut ordered: Vec<_> = saved.iter().filter(|r| !r.hidden).collect();
        ordered.sort_by_key(|r| {
            std::cmp::Reverse((self.active.as_ref() == Some(&r.login.key), r.login.seen))
        });
        for row in ordered {
            let data = record(row)?;
            if let Ok(id) = identity(&data)
                && !seen.insert(id)
            {
                continue;
            }
            let mut login = row.login.clone();
            login.active = self.active.as_ref() == Some(&login.key)
                && self
                    .owner
                    .as_ref()
                    .is_some_and(|v| identity(&data).as_ref() == Ok(v));
            login.own = login.active;
            login.switchable = data["auth"].get("setupToken").is_none() && identity(&data).is_ok();
            login.lapsed = if lapsed(&data) {
                Some(Lapse::new("Sign in to Claude Code again")?)
            } else {
                None
            };
            let rank = (
                login.lapsed.is_none(),
                login.on && login.lapsed.is_none(),
                login.seen,
            );
            if data["held"] != true && best.is_none_or(|b| rank > b) {
                stand_in = Some(rows.len());
                best = Some(rank);
            }
            rows.push(login);
        }
        if self.active.is_none()
            && let Some(i) = stand_in
        {
            rows[i].first = true;
        }
        Ok(rows)
    }
}

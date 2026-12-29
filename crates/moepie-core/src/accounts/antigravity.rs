//! agy owns unified OAuth. These are its on-disk formats and the private
//! credentials retained in 0.1.x logins.json.
mod cli;
mod keyring;
mod legacy;
pub mod models;
pub mod quota;
mod switching;
pub mod timeline;

pub use cli::{Cli, Home};
pub use keyring::{Entry, EntryOp, Location, Platform, Slot, decode_keychain};
pub use legacy::LegacyGrant;
pub use switching::{Desktop, GuardStatus, LoginChange, Switch, SwitchNotice};

use super::{SavedLogin, StoredSource, disk::Disk, records::source_rows};
use crate::{
    clock::{Clock, Timestamp},
    logins::{Connection, Error, Observed},
    providers::{JsonFields, ProviderSet, ProviderSettings},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::to_raw_value};
use std::{path::Path, sync::Arc};

pub const ID: &str = "antigravity";
const UNIFIED: &str = "unified";
const SIDECAR: &str = "agyUnified";

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub enum Track {
    Legacy,
    Unified,
}

/// Private 0.1.x Google credential. Never serialize it into public account facts.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Auth {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub access_token: String,
    pub refresh_token: String,
    #[serde(rename = "expiry_date", skip_serializing_if = "is_zero")]
    pub expiry_ms: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub project: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub client: String,
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

impl Auth {
    pub fn track(&self) -> Result<Track, Error> {
        match self.client.as_str() {
            "" => Ok(Track::Legacy),
            UNIFIED => Ok(Track::Unified),
            _ => Err(Error::Storage),
        }
    }

    pub fn as_token(&self, user: &str, plan: &str, now: Timestamp) -> Result<Token, Error> {
        let mut token = json!({"refresh_token": self.refresh_token, "token_type": "Bearer"});
        if !self.access_token.is_empty() {
            token["access_token"] = json!(self.access_token);
        }
        if let Ok(expiry) = Timestamp::from_millisecond(self.expiry_ms)
            && self.expiry_ms > 0
        {
            token["expiry"] = json!(expiry.to_string());
            if self.track()? == Track::Legacy && expiry > now {
                token["expires_in"] = json!(expiry.as_second() - now.as_second());
            }
        }
        let mut raw = json!({"token": token, "auth_method": "consumer", "id_token_email": user});
        if self.track()? == Track::Unified {
            raw["unified"] = json!(true);
            if !plan.is_empty() {
                raw["tier_display_name"] = json!(plan);
            }
        }
        Token::parse(&raw.to_string())
    }
}

#[derive(Deserialize)]
struct StoredToken {
    token: Value,
    #[serde(default)]
    unified: bool,
    #[serde(default)]
    id_token_email: String,
    #[serde(default)]
    id_token: String,
    #[serde(default)]
    tier_display_name: String,
}

#[derive(Clone)]
pub struct Token {
    raw: String,
    user: String,
    plan: String,
    auth: Auth,
    expiry: Option<Timestamp>,
    track: Track,
}

impl Token {
    pub fn parse(raw: &str) -> Result<Self, Error> {
        let value: StoredToken = serde_json::from_str(raw).map_err(|_| Error::Storage)?;
        let user = if value.id_token_email.is_empty() {
            jwt_email(&value.id_token).ok_or(Error::Storage)?
        } else {
            value.id_token_email
        };
        let token = &value.token;
        let refresh = string(token, "refresh_token");
        if !valid_user(&user) || refresh.trim().is_empty() {
            return Err(Error::Storage);
        }
        let expiry = string(token, "expiry")
            .parse::<Timestamp>()
            .ok()
            .filter(|t| t.as_second() > 0);
        let auth = Auth {
            access_token: string(token, "access_token").into(),
            refresh_token: refresh.into(),
            expiry_ms: expiry.map_or(0, |t| t.as_millisecond()),
            project: String::new(),
            client: if value.unified {
                UNIFIED.into()
            } else {
                String::new()
            },
        };
        Ok(Self {
            raw: raw.into(),
            user,
            plan: safe_plan(value.tier_display_name),
            auth,
            expiry,
            track: if value.unified {
                Track::Unified
            } else {
                Track::Legacy
            },
        })
    }

    pub fn raw(&self) -> &str {
        &self.raw
    }
    pub fn user(&self) -> &str {
        &self.user
    }
    pub fn plan(&self) -> &str {
        &self.plan
    }
    pub fn track(&self) -> Track {
        self.track
    }
    pub fn auth(&self) -> &Auth {
        &self.auth
    }

    pub fn live_at(&self, now: Timestamp) -> bool {
        !self.auth.access_token.trim().is_empty() && self.expiry.is_some_and(|at| at > now)
    }

    pub fn force_refresh(&self) -> Result<String, Error> {
        let mut value: JsonFields = serde_json::from_str(&self.raw).map_err(|_| Error::Storage)?;
        let token = value.get("token").ok_or(Error::Storage)?;
        let mut token: JsonFields =
            serde_json::from_str(token.get()).map_err(|_| Error::Storage)?;
        put(&mut token, "expiry", "2000-01-01T00:00:00Z")?;
        if self.track == Track::Legacy {
            token.remove("expires_in");
        }
        put(&mut value, "token", &token)?;
        serde_json::to_string(&value).map_err(|_| Error::Storage)
    }

    pub fn same_login(&self, other: &Self) -> bool {
        self.track == other.track
            && self.user.eq_ignore_ascii_case(&other.user)
            && self.auth.refresh_token == other.auth.refresh_token
    }

    pub fn observed(&self) -> Result<Observed, Error> {
        let seat = self.user.to_ascii_lowercase();
        // A reconstructed legacy payload includes a relative expires_in.
        // Counting down to the same absolute expiry is not a rotation.
        if self.track == Track::Legacy {
            let stable = serde_json::to_vec(&self.auth).map_err(|_| Error::Storage)?;
            return Observed::new(seat, &stable);
        }
        Observed::new(seat, self.raw.as_bytes())
    }

    pub fn connection(&self) -> Result<Connection, Error> {
        if self.track != Track::Unified {
            return Err(Error::Storage);
        }
        let mut fields = JsonFields::new();
        put(&mut fields, "auth", &self.auth)?;
        put(&mut fields, SIDECAR, &self.raw)?;
        if !self.plan.is_empty() {
            put(&mut fields, "plan", &self.plan)?;
        }
        Ok(Connection {
            seat: self.user.to_ascii_lowercase(),
            user: self.user.clone(),
            fields,
        })
    }
}

pub struct Renewed {
    pub(crate) auth: Option<Auth>,
    pub(crate) sidecar: String,
    pub(crate) plan: String,
}

pub struct Saved {
    pub auth: Option<Auth>,
    pub unified: Option<Token>,
    pub refused: bool,
    held: bool,
    access_only: bool,
}

impl Saved {
    pub fn read(row: &SavedLogin) -> Result<Self, Error> {
        if row.login.agent != ID || !valid_user(&row.login.user) {
            return Err(Error::Storage);
        }
        let value: Value = serde_json::from_str(row.record.get()).map_err(|_| Error::Storage)?;
        let auth: Option<Auth> = value
            .get("auth")
            .filter(|v| !v.is_null())
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| Error::Storage)?;
        let unified = match string(&value, SIDECAR) {
            "" => None,
            raw => {
                let token = Token::parse(raw)?;
                if token.track() != Track::Unified
                    || !token.user().eq_ignore_ascii_case(&row.login.user)
                {
                    return Err(Error::Conflict);
                }
                Some(token)
            }
        };
        Ok(Self {
            auth,
            unified,
            refused: string(&value, "refused").starts_with("revoked:"),
            held: value
                .get("held")
                .and_then(Value::as_bool)
                .unwrap_or_default(),
            access_only: value
                .get("accessOnly")
                .and_then(Value::as_bool)
                .unwrap_or_default(),
        })
    }

    pub fn renewable(&self, row: &SavedLogin, now: Timestamp) -> Result<Token, Error> {
        if row.login.paused
            || row.login.off_until.is_some_and(|until| until > now)
            || (!row.login.on && row.login.off_until.is_none())
        {
            return Err(Error::Conflict);
        }
        self.gateway_token(row, now)
    }

    pub fn renewed(&self, fresh: &Token) -> Result<Renewed, Error> {
        if fresh.track() != Track::Unified {
            return Err(Error::Refused);
        }
        let (auth, plan) = if let Some(old) = &self.auth {
            if old.track()? == Track::Legacy {
                (None, String::new())
            } else {
                let mut auth = fresh.auth().clone();
                auth.project.clone_from(&old.project);
                (Some(auth), fresh.plan().into())
            }
        } else {
            (Some(fresh.auth().clone()), fresh.plan().into())
        };
        Ok(Renewed {
            auth,
            sidecar: fresh.raw().into(),
            plan,
        })
    }

    pub fn for_gateway(&self, row: &SavedLogin, now: Timestamp) -> Result<(Token, String), Error> {
        let token = self.gateway_token(row, now)?;
        let project = self
            .auth
            .as_ref()
            .map_or_else(String::new, |auth| auth.project.clone());
        Ok((token, project))
    }

    fn gateway_token(&self, row: &SavedLogin, now: Timestamp) -> Result<Token, Error> {
        if self.held || self.access_only || row.hidden {
            return Err(Error::Conflict);
        }
        if self.unified.is_some()
            || self
                .auth
                .as_ref()
                .is_some_and(|auth| auth.track() == Ok(Track::Unified))
        {
            return self.unified_for(row, now);
        }
        if self.refused {
            return Err(Error::Refused);
        }
        let auth = self.auth.as_ref().ok_or(Error::Missing)?;
        auth.as_token(&row.login.user, &row.login.plan, now)
    }

    pub fn unified_for(&self, row: &SavedLogin, now: Timestamp) -> Result<Token, Error> {
        // The old refusal field belongs to auth. A separate unified grant
        // survives refusal of a legacy grant with its own refresh token.
        if self.refused
            && !self
                .auth
                .as_ref()
                .zip(self.unified.as_ref())
                .is_some_and(|(auth, token)| {
                    auth.track() == Ok(Track::Legacy)
                        && !auth.refresh_token.trim().is_empty()
                        && auth.refresh_token != token.auth().refresh_token
                })
        {
            return Err(Error::Refused);
        }
        if let Some(token) = &self.unified {
            return Ok(token.clone());
        }
        let auth = self.auth.as_ref().ok_or(Error::Missing)?;
        if auth.track()? != Track::Unified {
            return Err(Error::Missing);
        }
        auth.as_token(&row.login.user, &row.login.plan, now)
    }
}

/// Called within A2's account transaction, after the saved seat was matched.
pub(crate) fn merge_login(old: &SavedLogin, fields: &mut JsonFields) -> Result<(), Error> {
    let saved = Saved::read(old)?;
    let auth = saved.auth.as_ref();
    if let Some(auth) = auth
        && !saved.refused
        && !auth.refresh_token.is_empty()
        && auth.track()? == Track::Legacy
    {
        fields.remove("auth");
        fields.remove("plan");
    } else if let Some(old) = auth {
        let raw = fields.get("auth").ok_or(Error::Storage)?;
        let mut new: Auth = serde_json::from_str(raw.get()).map_err(|_| Error::Storage)?;
        new.project.clone_from(&old.project);
        put(fields, "auth", &new)?;
    }
    Ok(())
}

pub fn seat(row: &SavedLogin) -> Result<String, Error> {
    if !valid_user(&row.login.user) {
        return Err(Error::Storage);
    }
    Ok(row.login.user.to_ascii_lowercase())
}

/// Discover old standalone logins without opening a keyring or creating config.
pub fn has_saved(
    root: &Path,
    clock: Arc<dyn Clock>,
    previously_found: bool,
) -> Result<bool, super::Error> {
    let disk = Disk::new(root, clock);
    if disk.disabled()? {
        return Ok(false);
    }
    // A running gateway keeps its last good view. A cold start can discover
    // accounts from the backup, using the same precedence as the library.
    let stored = disk.current().or_else(|error| {
        if previously_found {
            Err(error)
        } else {
            disk.backup()
        }
    })?;
    let source = StoredSource(ID.into());
    Ok(source_rows(&stored.rows, &source)?.iter().any(|row| {
        !row.hidden
            && Saved::read(row).is_ok_and(|saved| {
                saved.unified.is_some()
                    || saved
                        .auth
                        .is_some_and(|auth| auth.track().is_ok() && !auth.refresh_token.is_empty())
            })
    }))
}

pub fn provider() -> ProviderSettings {
    let mut provider = ProviderSettings::new(ID);
    provider.account_only = true;
    provider
}

pub fn eligible(set: &ProviderSet) -> bool {
    set.providers
        .iter()
        .filter(|p| p.id.eq_ignore_ascii_case(ID))
        .all(|p| {
            p.id == ID && p.enabled && p.account_only && p.preset.is_none() && p.keys.is_empty()
        })
}

pub(super) fn valid_user(user: &str) -> bool {
    user.len() <= 254
        && user.contains('@')
        && !user.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn safe_plan(plan: String) -> String {
    if plan.len() <= 120 && !plan.chars().any(char::is_control) {
        plan
    } else {
        String::new()
    }
}

fn jwt_email(token: &str) -> Option<String> {
    let payload = URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?;
    let json = serde_json::from_slice::<Value>(&payload).ok()?;
    Some(json.get("email")?.as_str()?.to_owned())
}

fn string<'a>(value: &'a Value, field: &str) -> &'a str {
    value.get(field).and_then(Value::as_str).unwrap_or_default()
}

fn put(fields: &mut JsonFields, key: &str, value: impl Serialize) -> Result<(), Error> {
    fields.insert(
        key.into(),
        to_raw_value(&value).map_err(|_| Error::Storage)?,
    );
    Ok(())
}

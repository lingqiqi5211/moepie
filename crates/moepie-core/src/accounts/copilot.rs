//! Copilot's private GitHub credential and 0.1.x login record.
pub mod cli;

use super::{Error, Lapse, Login, Replacement, SavedLogin, SavedLogins, Source};
use crate::{
    clock::Timestamp,
    logins::{self, Connection, Workspace},
    providers::{ProviderSet, ProviderSettings},
};
use moepie_protocol::vendor::{
    COPILOT_API, GITHUB_API, GITHUB_SITE, copilot_enterprise_api, copilot_standard_api,
    github_enterprise, github_standard,
};
use reqwest::{Url, header::HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::value::to_raw_value;
use sha2::{Digest, Sha256};

pub const ID: &str = "copilot";
const LAPSED: &str = "GitHub refused this Copilot sign-in; sign in again";

/// An empty stored host denotes github.com. Every request origin is derived
/// from this validated value, never from provider configuration.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct Host(String);

impl Host {
    pub fn parse(input: &str) -> Result<Self, logins::Error> {
        let input = input.trim().to_ascii_lowercase();
        let host = input
            .strip_prefix("https://")
            .or_else(|| input.strip_prefix("http://"))
            .unwrap_or(&input);
        let host = host.strip_suffix('/').unwrap_or(host);
        if (host.is_empty() && input.is_empty()) || github_standard(host) {
            Ok(Self::default())
        } else if github_enterprise(host) {
            Ok(Self(host.into()))
        } else {
            Err(logins::Error::Unavailable)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn login(&self, path: &str) -> Url {
        let site = if self.0.is_empty() {
            GITHUB_SITE
        } else {
            &self.0
        };
        format!("https://{site}/login/{path}")
            .parse()
            .expect("GitHub URL")
    }

    pub fn github(&self, path: &str) -> Url {
        let site = if self.0.is_empty() {
            GITHUB_API.into()
        } else {
            format!("api.{}", self.0)
        };
        format!("https://{site}/{path}")
            .parse()
            .expect("GitHub API URL")
    }

    pub fn session_api(&self, endpoint: &str) -> Result<Url, logins::Error> {
        let url: Url = if endpoint.is_empty() {
            let service = if self.0.is_empty() {
                COPILOT_API.into()
            } else {
                format!("copilot-api.{}", self.0)
            };
            format!("https://{service}")
                .parse()
                .map_err(|_| logins::Error::Network)?
        } else {
            endpoint.parse().map_err(|_| logins::Error::Network)?
        };
        let matches = url.host_str().is_some_and(|host| {
            if self.0.is_empty() {
                copilot_standard_api(host)
            } else {
                copilot_enterprise_api(host, &self.0)
            }
        });
        if !matches
            || url.scheme() != "https"
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(logins::Error::Network);
        }
        Ok(url)
    }

    pub fn account_name(&self, login: &str) -> String {
        if self.0.is_empty()
            || login
                .to_ascii_lowercase()
                .ends_with(&format!("@{}", self.0))
        {
            login.into()
        } else {
            format!("{login}@{}", self.0)
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Auth {
    host: Host,
    token: String,
}

#[derive(Serialize, Deserialize)]
struct LegacyAuth {
    oauth_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    host: String,
}

#[derive(Deserialize)]
struct Record {
    auth: Option<LegacyAuth>,
    #[serde(default)]
    refused: String,
    #[serde(default, rename = "accessSku")]
    access_sku: String,
}

fn record(row: &SavedLogin) -> Result<Record, logins::Error> {
    serde_json::from_str(row.record.get()).map_err(|_| logins::Error::Storage)
}

impl Auth {
    pub fn new(host: Host, token: String) -> Result<Self, logins::Error> {
        if token.is_empty()
            || !token.bytes().all(|b| b.is_ascii_graphic())
            || HeaderValue::from_str(&token).is_err()
        {
            return Err(logins::Error::Refused);
        }
        Ok(Self { host, token })
    }

    pub fn saved(row: &SavedLogin) -> Result<Self, logins::Error> {
        let auth = record(row)?.auth.ok_or(logins::Error::Missing)?;
        let host = Host::parse(&auth.host)?;
        if host.as_str() != auth.host
            || row
                .login
                .user
                .rsplit_once('@')
                .is_some_and(|(login, site)| {
                    login.is_empty()
                        || host.as_str().is_empty()
                        || !site.eq_ignore_ascii_case(host.as_str())
                })
        {
            return Err(logins::Error::Conflict);
        }
        Self::new(host, auth.oauth_token)
    }

    pub fn host(&self) -> &Host {
        &self.host
    }

    pub fn authorization(&self, scheme: &str) -> HeaderValue {
        let mut value =
            HeaderValue::from_str(&format!("{scheme} {}", self.token)).expect("valid credential");
        value.set_sensitive(true);
        value
    }

    fn mark(&self) -> String {
        let mut digest = Sha256::new();
        digest.update(b"copilot\0");
        digest.update(self.token.as_bytes());
        let sum = digest.finalize();
        format!(
            "{:016x}{:08x}",
            u64::from_be_bytes(sum[..8].try_into().unwrap()),
            u32::from_be_bytes(sum[8..12].try_into().unwrap())
        )
    }

    pub fn connection(
        self,
        login: &str,
        plan: &str,
        sku: &str,
    ) -> Result<Connection, logins::Error> {
        if login.is_empty()
            || login.len() > 100
            || !login
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(logins::Error::Refused);
        }
        let user = self.host.account_name(login);
        let auth = LegacyAuth {
            oauth_token: self.token,
            host: self.host.0,
        };
        Ok(Connection {
            seat: super::normalized(&user),
            user,
            fields: [
                (
                    "auth".into(),
                    to_raw_value(&auth).map_err(|_| logins::Error::Storage)?,
                ),
                (
                    "plan".into(),
                    to_raw_value(plan).map_err(|_| logins::Error::Storage)?,
                ),
                (
                    "accessSku".into(),
                    to_raw_value(sku).map_err(|_| logins::Error::Storage)?,
                ),
            ]
            .into(),
        })
    }

    pub fn mark_refused(
        &self,
        store: &dyn SavedLogins,
        row: &SavedLogin,
        now: Timestamp,
    ) -> Result<(), Error> {
        if Self::saved(row).ok().as_ref() != Some(self) {
            return Err(Error::Conflict);
        }
        let record = to_raw_value(&serde_json::json!({"lapsed": LAPSED, "refused": self.mark()}))
            .map_err(|_| Error::InvalidData)?;
        store.save(
            &[Replacement {
                previous: Some(row),
                record: &record,
                state: None,
            }],
            now,
        )?;
        Ok(())
    }
}

pub fn plan_label(plan: &str, sku: &str) -> String {
    let name = match (plan.to_ascii_lowercase().as_str(), sku) {
        (_, "free_educational_quota") | ("individual_edu", _) => "Education",
        (_, "free_limited_copilot") | ("free", _) => "Free",
        ("individual", _) => "Pro",
        ("individual_pro", _) => "Pro+",
        ("individual_max", _) => "Max",
        ("business", _) => "Business",
        ("enterprise", _) => "Enterprise",
        _ => {
            let mut chars = plan.chars();
            return chars
                .next()
                .map(|c| format!("{}{}", c.to_uppercase(), chars.as_str()))
                .unwrap_or_default();
        }
    };
    name.into()
}

pub fn saved_seat(row: &SavedLogin) -> Result<String, logins::Error> {
    let user = match Auth::saved(row) {
        Ok(auth) => auth.host.account_name(&row.login.user),
        Err(logins::Error::Missing) => row.login.user.clone(),
        Err(err) => return Err(err),
    };
    Ok(super::normalized(&user))
}

/// Keep a pre-qualified legacy record's name on reauthorization. Its stable
/// key and the settings indexed by the old name continue to refer to it.
pub fn naming(rows: &[Workspace<'_>], seat: &str, name: &str) -> Result<String, logins::Error> {
    Ok(rows
        .iter()
        .find(|row| row.seat == seat)
        .map_or(name, |row| row.user)
        .into())
}

pub struct Stored;
impl Source for Stored {
    fn provider(&self) -> &str {
        ID
    }
    fn agent(&self) -> &str {
        ID
    }

    fn logins(&self, saved: &[SavedLogin], _: Timestamp) -> Result<Vec<Login>, Error> {
        let mut rows = Vec::new();
        for row in saved.iter().filter(|r| !r.hidden) {
            let Ok(auth) = Auth::saved(row) else { continue };
            let facts = record(row).map_err(|_| Error::InvalidData)?;
            let mut login = row.login.clone();
            login.plan = plan_label(&login.plan, &facts.access_sku);
            login.lapsed = (login.lapsed.is_some()
                && facts.refused.split(',').any(|mark| mark == auth.mark()))
            .then(|| Lapse::new(LAPSED))
            .transpose()?;
            rows.push(login);
        }
        Ok(rows)
    }
}

pub fn provider() -> ProviderSettings {
    let mut p = ProviderSettings::new(ID);
    p.name = "GitHub Copilot".into();
    p.account_only = true;
    p
}

pub fn eligible(set: &ProviderSet) -> bool {
    set.providers
        .iter()
        .filter(|p| p.id.eq_ignore_ascii_case(ID))
        .all(|p| {
            p.id == ID && p.account_only && p.enabled && p.preset.is_none() && p.keys.is_empty()
        })
}

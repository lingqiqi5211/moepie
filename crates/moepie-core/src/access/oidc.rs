//! Blocking rule management. All paths take the data root, never the legacy
//! file or the v2 subdirectory. Never use a backup to authenticate a caller.
mod cache;
mod pattern;
mod signature;
mod store;
mod transport;
use super::{Key, MAX_TTL, MIN_TTL};
pub use cache::Issuers;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};
pub use store::{
    Entry, Listing, Migration, add, path, read_raw, remove, rules, update, validate_and_encode,
};

pub const FILE_NAME: &str = "oidc-rules.json";
pub const GITHUB: &str = moepie_protocol::vendor::GITHUB_ACTIONS_ISSUER;

/// Persist exactly the fields of the 0.1.17 rule. Defaults apply only to
/// explicit edits, never while interpreting existing data.
#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub key: String,
    pub issuer: String,
    pub audience: String,
    pub claims: BTreeMap<String, String>,
    pub ttl: i64,
}
pub struct Policy {
    pub parent: String,
    pub issuer: String,
    pub audience: String,
    pub lifetime: Duration,
    pub claims: BTreeMap<String, Regex>,
}
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("OIDC rule file unavailable")]
    Io,
    #[error("OIDC rule file backup failed")]
    Backup,
    #[error("OIDC rule file changed")]
    Conflict,
    #[error("OIDC rule not found")]
    NotFound,
    #[error("expected a JSON array of OIDC rules")]
    Document,
    #[error("missing, unknown or malformed rule fields")]
    Fields,
    #[error("invalid or duplicate rule id")]
    Id,
    #[error("invalid HTTPS issuer")]
    Issuer,
    #[error("invalid audience")]
    Audience,
    #[error("invalid lifetime in seconds")]
    Lifetime,
    #[error("invalid claim name or pattern")]
    Claims,
    #[error("GitHub Actions requires an exact repository or owner")]
    Scope,
    #[error("parent key missing or unable to issue keys")]
    Parent,
    #[error("gateway key file unavailable")]
    Keys,
}
impl Rule {
    fn defaults(&mut self) -> Result<(), Error> {
        if self.id.is_empty() {
            self.id = super::random::<6>().map_err(|_| Error::Io)?;
        }
        self.issuer = self.issuer.trim().trim_end_matches('/').to_owned();
        if self.issuer.is_empty() {
            self.issuer = GITHUB.to_owned();
        }
        self.audience = self.audience.trim().to_owned();
        if self.audience.is_empty() {
            self.audience = format!("magpie-{}", self.id);
        }
        if self.ttl == 0 {
            self.ttl = 3600;
        }
        Ok(())
    }
    fn compile(&self, keys: &[Key]) -> Result<Policy, Error> {
        if self.id.trim().is_empty() || self.id.trim() != self.id {
            return Err(Error::Id);
        }
        let url = url::Url::parse(&self.issuer).map_err(|_| Error::Issuer)?;
        if !self.issuer.starts_with("https://")
            || url.host().is_none()
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || self.issuer.ends_with('/')
            || self.issuer.chars().any(char::is_whitespace)
        {
            return Err(Error::Issuer);
        }
        if self.audience.trim().is_empty() {
            return Err(Error::Audience);
        }
        let lifetime = Duration::from_secs(self.ttl.try_into().map_err(|_| Error::Lifetime)?);
        if !(MIN_TTL..=MAX_TTL).contains(&lifetime) {
            return Err(Error::Lifetime);
        }
        if self.claims.is_empty() {
            return Err(Error::Claims);
        }
        if self.issuer == GITHUB
            && ![
                "repository",
                "repository_owner",
                "repository_id",
                "repository_owner_id",
            ]
            .iter()
            .any(|&name| {
                self.claims
                    .get(name)
                    .is_some_and(|s| !s.contains(['*', '?', '[', '\\']))
            })
        {
            return Err(Error::Scope);
        }
        let claims = self
            .claims
            .iter()
            .map(|(name, glob)| {
                if name.is_empty() || name.trim() != name || glob.is_empty() {
                    return Err(Error::Claims);
                }
                Ok((name.clone(), pattern::compile(glob).ok_or(Error::Claims)?))
            })
            .collect::<Result<_, _>>()?;
        if self.key.is_empty()
            || !keys.iter().any(|k| {
                k.id == self.key
                    && k.issues
                    && !k.off
                    && !k.browser
                    && !k.read_only
                    && k.issuer.is_empty()
                    && k.expires.is_none()
            })
        {
            return Err(Error::Parent);
        }
        Ok(Policy {
            parent: self.key.clone(),
            issuer: self.issuer.clone(),
            audience: self.audience.clone(),
            lifetime,
            claims,
        })
    }
}

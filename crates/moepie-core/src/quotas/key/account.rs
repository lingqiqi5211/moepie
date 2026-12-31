//! Account-wide cloud plan readings. Usage credentials are bound to each vendor's control plane.
mod ark;
mod tencent;

use super::{Card, Failure, source::setting};
use crate::{clock::Timestamp, providers::ProviderSettings};
use moepie_protocol::vendor;
use reqwest::{
    Method, Request, Url,
    header::{self, HeaderValue},
};
use ring::hmac;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    ArkCoding,
    ArkAgent,
    Tencent,
    Stepfun,
}

pub struct Source {
    pub vendor: Vendor,
    pub region: String,
    id: Option<String>,
    secret: Option<String>,
}

pub struct Team {
    pub id: String,
    pub row: Value,
}

impl Source {
    pub fn of(p: &ProviderSettings) -> Option<Self> {
        if p.is_remote() || p.account_only {
            return None;
        }
        [
            &p.endpoints.chat,
            &p.endpoints.anthropic,
            &p.endpoints.responses,
        ]
        .into_iter()
        .flatten()
        .filter_map(|s| Url::parse(s).ok())
        .find_map(|base| {
            let host = base.host_str()?;
            let path = format!("{}/", base.path().trim_end_matches('/'));
            let (vendor, region) = if let Some(site) = vendor::stepfun_site(host) {
                if p.keys.iter().any(|k| {
                    super::Source::of(p, k, super::Kind::Plan)
                        .is_ok_and(|r| r.is_some_and(|source| source.is_stepfun()))
                }) {
                    return None;
                }
                return Some(Self {
                    vendor: Vendor::Stepfun,
                    region: site.into(),
                    id: Some(p.id.clone()),
                    secret: None,
                });
            } else if let Some(region) = vendor::ark_region(host) {
                let vendor = if path.starts_with("/api/coding/") {
                    Vendor::ArkCoding
                } else if path.starts_with("/api/plan/") {
                    Vendor::ArkAgent
                } else {
                    return None;
                };
                (vendor, region)
            } else if path.starts_with("/plan/") {
                (Vendor::Tencent, vendor::cloud_plan_region(host)?)
            } else {
                return None;
            };
            Some(Self {
                vendor,
                region: region.into(),
                id: setting(p, "accessKeyID"),
                secret: setting(p, "secretAccessKey"),
            })
        })
    }
    pub fn tag(&self) -> String {
        let id = self.id.as_deref().unwrap_or_default();
        let group = match self.vendor {
            Vendor::ArkCoding => "ark-coding",
            Vendor::ArkAgent => "ark-agent",
            Vendor::Tencent => &self.region,
            Vendor::Stepfun => return super::stepfun::TAG.into(),
        };
        format!("plan {group} {}", &sha(id.as_bytes())[..16])
    }
    pub fn cache_id(&self) -> String {
        let secret = self.secret.as_deref().unwrap_or_default();
        let mut identity = self.tag();
        identity.push('\0');
        identity.push_str(secret);
        if self.vendor == Vendor::Stepfun {
            identity.push_str(&self.region);
        }
        sha(identity.as_bytes())[..16].to_owned()
    }
    pub fn matches_tag(&self, tag: &str) -> bool {
        if tag == self.tag()
            || tag
                .strip_prefix(&self.tag())
                .is_some_and(|s| s.starts_with(' '))
        {
            return true;
        }
        let access = self.id.as_deref().unwrap_or_default();
        let digest = sha(access.as_bytes());
        match self.vendor {
            Vendor::ArkCoding => tag == format!("volc getcodingplanusage {}", &digest[..16]),
            Vendor::ArkAgent => tag == format!("volc getafpusage {}", &digest[..16]),
            Vendor::Stepfun => false,
            Vendor::Tencent => {
                tag.starts_with(&format!("tencent {} ", self.region))
                    && tag.ends_with(&format!(" {}", &digest[..16]))
            }
        }
    }
    pub fn name(&self) -> &'static str {
        match self.vendor {
            Vendor::ArkCoding => "Coding Plan",
            Vendor::ArkAgent => "Agent Plan",
            Vendor::Tencent => "Token Plan Enterprise",
            Vendor::Stepfun => "Step Plan",
        }
    }
    pub fn missing(&self) -> bool {
        self.vendor != Vendor::Stepfun && (self.id.is_none() || self.secret.is_none())
    }
    pub fn request(&self, now: Timestamp, team: Option<&str>) -> Result<Request, Failure> {
        let pair = self
            .id
            .as_deref()
            .zip(self.secret.as_deref())
            .ok_or(Failure::Unauthorized)?;
        match self.vendor {
            Vendor::Tencent => tencent::request_plan(self, pair, now, team),
            Vendor::Stepfun => Err(Failure::Unavailable),
            Vendor::ArkCoding | Vendor::ArkAgent => ark::request_plan(self, pair, now),
        }
    }
    pub fn ark_card(&self, body: &Value) -> Result<Card, Failure> {
        ark::card(self, body)
    }
    pub fn teams(&self, body: &Value) -> Result<Vec<Team>, Failure> {
        tencent::teams(body)
    }
    pub fn team_card(
        &self,
        team: &Team,
        details: Option<&Value>,
        many: bool,
        now: Timestamp,
    ) -> Result<Card, Failure> {
        tencent::card(self, team, details, many, now)
    }
    pub fn team_tag(&self, team: &str) -> String {
        format!("{} {}", self.tag(), &sha(team.as_bytes())[..16])
    }
}

pub fn owners(p: &ProviderSettings, now: Timestamp) -> Vec<String> {
    p.enabled_keys(now).map(|k| k.id.clone()).collect()
}

fn request(host: &str, content: &'static str, body: Vec<u8>) -> Result<Request, Failure> {
    let mut req = Request::new(
        Method::POST,
        Url::parse(&format!("https://{host}/")).map_err(|_| Failure::Unavailable)?,
    );
    req.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content));
    req.headers_mut()
        .insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    *req.body_mut() = Some(body.into());
    Ok(req)
}
fn head(req: &mut Request, name: &'static str, value: &str) -> Result<(), Failure> {
    let mut value = HeaderValue::from_str(value).map_err(|_| Failure::Unavailable)?;
    value.set_sensitive(name == "authorization");
    req.headers_mut().insert(name, value);
    Ok(())
}
fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn mac(key: &[u8], text: &str) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), text.as_bytes())
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn response_error(body: &Value) -> Result<(), Failure> {
    let error = if body["ResponseMetadata"]["Error"].is_object() {
        &body["ResponseMetadata"]["Error"]
    } else {
        &body["Response"]["Error"]
    };
    let code = error["Code"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if code.is_empty() && error["Message"].as_str().unwrap_or_default().is_empty() {
        return Ok(());
    }
    if [
        "accesskey",
        "secretid",
        "signature",
        "authfailure",
        "denied",
        "unauthorized",
    ]
    .iter()
    .any(|part| code.contains(part))
    {
        Err(Failure::Unauthorized)
    } else {
        Err(Failure::Temporary)
    }
}

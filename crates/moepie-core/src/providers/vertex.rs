//! Project settings kept under the private `discovery.vertex` map.
mod client;
mod grant;
mod paths;
pub use client::{VertexClient, VertexError};
pub use paths::{CredentialPaths, Source};

use super::{JsonFields, Protocol, ProviderError, ProviderSettings, presets};
use regex_lite::Regex;
use reqwest::{Method, Request, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, value::to_raw_value};
use std::{path::Path, sync::LazyLock};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Vertex {
    #[serde(deserialize_with = "string")]
    pub project: String,
    #[serde(deserialize_with = "string")]
    pub location: String,
    #[serde(deserialize_with = "string")]
    pub credentials: String,
    #[serde(deserialize_with = "string")]
    pub impersonate: String,
}

fn string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

static PROJECT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9.:-]*[a-z0-9]$").unwrap());
static LOCATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z]+(-[a-z0-9]+)*$").unwrap());
static ACCOUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^\s@/]+@[^\s@/]+$").unwrap());

impl ProviderSettings {
    pub fn is_vertex(&self) -> bool {
        self.preset.as_deref() == Some("google-vertex")
    }
    pub fn vertex(&self) -> Result<Option<Vertex>, ProviderError> {
        if !self.is_vertex() {
            return Ok(None);
        }
        if !self.keys.is_empty() {
            return Err(ProviderError::Endpoint.at("keys"));
        }
        let Some(raw) = self.discovery.get("vertex") else {
            return Ok(None);
        };
        let mut v: Vertex = serde_json::from_str(raw.get())
            .map_err(|_| ProviderError::Invalid.at("discovery.vertex"))?;
        v.project = v.project.trim().to_ascii_lowercase();
        v.location = v.location.trim().to_ascii_lowercase();
        v.credentials = v.credentials.trim().into();
        v.impersonate = v.impersonate.trim().to_ascii_lowercase();
        if v.location.is_empty() {
            v.location = "global".into();
        }
        v.validate()?;
        Ok(Some(v))
    }
    pub(super) fn normalize_project(&mut self) -> Result<(), ProviderError> {
        if !self.is_vertex() {
            self.discovery.remove("vertex");
            return Ok(());
        }
        if let Some(v) = self.vertex()? {
            self.discovery.insert(
                "vertex".into(),
                to_raw_value(&v).map_err(|_| ProviderError::Invalid)?,
            );
        }
        self.endpoints = Default::default();
        self.decide = None;
        Ok(())
    }
    pub(super) fn check_project_save(&self) -> Result<(), ProviderError> {
        if self.is_vertex() && self.vertex()?.is_none() {
            return Err(ProviderError::Invalid.at("discovery.vertex.project"));
        }
        Ok(())
    }
}
impl Vertex {
    fn validate(&self) -> Result<(), ProviderError> {
        let field = if !PROJECT.is_match(&self.project) {
            "project"
        } else if !LOCATION.is_match(&self.location) {
            "location"
        } else if !self.credentials.is_empty()
            && !Path::new(&self.credentials).is_absolute()
            && !Path::new(&self.credentials).starts_with("~")
        {
            "credentials"
        } else if !self.impersonate.is_empty() && !ACCOUNT.is_match(&self.impersonate) {
            "impersonate"
        } else {
            return Ok(());
        };
        Err(ProviderError::Invalid.at(format!("discovery.vertex.{field}")))
    }
    pub fn base(&self) -> Result<String, ProviderError> {
        self.validate()?;
        let host = match self.location.as_str() {
            "global" => "aiplatform.googleapis.com".to_string(),
            loc @ ("us" | "eu") => format!("aiplatform.{loc}.rep.googleapis.com"),
            loc => format!("{loc}-aiplatform.googleapis.com"),
        };
        Ok(format!(
            "https://{host}/v1/projects/{}/locations/{}",
            self.project, self.location
        ))
    }
    pub fn models(&self) -> Vec<String> {
        let Some(ids) = presets()
            .get("google-vertex")
            .and_then(|p| p.models.as_ref())
        else {
            return vec![];
        };
        ids.iter()
            .filter(|m| match self.location.as_str() {
                "global" => true,
                "us" | "eu" => {
                    m.starts_with("gemini-3") && m.contains("-flash") && !m.contains("preview")
                }
                _ => m.starts_with("gemini-2.5-"),
            })
            .cloned()
            .collect()
    }
    pub fn protocol(model: &str) -> Protocol {
        if model.contains('/') {
            Protocol::Chat
        } else if model
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("claude-"))
        {
            Protocol::Messages
        } else {
            Protocol::Gemini
        }
    }
    /// Translate a protocol-native body already addressed to the upstream model.
    /// Claude names the model in its body, and Gemini uses the supplied stream flag.
    pub fn request(
        &self,
        model: &str,
        path: &str,
        stream: bool,
        body: Vec<u8>,
    ) -> Result<Request, ProviderError> {
        if model.is_empty() {
            return Err(ProviderError::Models);
        }
        let (suffix, body) = match Self::protocol(model) {
            Protocol::Chat => ("/endpoints/openapi/chat/completions".into(), body),
            Protocol::Messages => claude(model, path, &body)?,
            _ => (gemini_path(model, stream), body),
        };
        let url = Url::parse(&format!("{}{suffix}", self.base()?))
            .map_err(|_| ProviderError::Endpoint)?;
        let mut req = Request::new(Method::POST, url);
        req.headers_mut().insert(
            "content-type",
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        *req.body_mut() = Some(body.into());
        Ok(req)
    }
    /// Probe the provider using Gemini. Model Garden partners require opt-in.
    pub fn default_probe(&self) -> Result<Request, ProviderError> {
        let model = self
            .models()
            .into_iter()
            .find(|id| Self::protocol(id) == Protocol::Gemini)
            .ok_or(ProviderError::Models)?;
        self.probe(&model)
    }
    /// Minimal connectivity probe for an explicitly selected model.
    pub fn probe(&self, model: &str) -> Result<Request, ProviderError> {
        let body = match Self::protocol(model) {
            Protocol::Gemini => {
                let mut config = json!({"maxOutputTokens":16});
                let lower = model.to_ascii_lowercase();
                if lower.starts_with("gemini-2.5") {
                    let budget = if lower.starts_with("gemini-2.5-pro") {
                        128
                    } else {
                        0
                    };
                    config["thinkingConfig"] = json!({"thinkingBudget":budget});
                } else if lower
                    .strip_prefix("gemini-")
                    .and_then(|s| {
                        s.split(|c: char| !c.is_ascii_digit())
                            .next()?
                            .parse::<u32>()
                            .ok()
                    })
                    .is_some_and(|n| n >= 3)
                {
                    config["thinkingConfig"] = json!({"thinkingLevel":"low"});
                }
                json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}],"generationConfig":config})
            }
            _ => json!({"model":model,"messages":[{"role":"user","content":"hi"}],"max_tokens":16}),
        };
        let mut req = self.request(model, "", false, body.to_string().into_bytes())?;
        *req.timeout_mut() = Some(std::time::Duration::from_secs(30));
        Ok(req)
    }
}

pub fn gemini_path(model: &str, stream: bool) -> String {
    let verb = if stream {
        "streamGenerateContent?alt=sse"
    } else {
        "generateContent"
    };
    format!("/publishers/google/models/{}:{verb}", escape(model))
}
fn escape(s: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~$&+:=@".contains(&b) {
            out.push(b as char);
        } else {
            write!(out, "%{b:02X}").unwrap();
        }
    }
    out
}
fn claude(model: &str, path: &str, body: &[u8]) -> Result<(String, Vec<u8>), ProviderError> {
    let mut fields: JsonFields =
        serde_json::from_slice(body).map_err(|_| ProviderError::Invalid)?;
    if fields
        .get("model")
        .and_then(|m| serde_json::from_str::<String>(m.get()).ok())
        .as_deref()
        != Some(model)
    {
        return Err(ProviderError::Models);
    }
    fields
        .entry("anthropic_version".into())
        .or_insert_with(|| to_raw_value("vertex-2023-10-16").unwrap());
    let at = if path
        .split('?')
        .next()
        .unwrap_or_default()
        .ends_with("/count_tokens")
    {
        "count-tokens:rawPredict".into()
    } else {
        fields.remove("model");
        let verb = if fields.get("stream").is_some_and(|s| s.get() == "true") {
            "streamRawPredict"
        } else {
            "rawPredict"
        };
        format!("{}:{verb}", escape(model))
    };
    Ok((
        format!("/publishers/anthropic/models/{at}"),
        serde_json::to_vec(&fields).map_err(|_| ProviderError::Invalid)?,
    ))
}

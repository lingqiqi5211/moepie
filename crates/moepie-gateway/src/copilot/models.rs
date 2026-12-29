use super::{AUTO, Loopback, Session};
use moepie_core::{catalog::Model, clock::Timestamp, logins::Error};
use moepie_protocol::Protocol;
use reqwest::{Method, Request, header::HeaderValue};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub struct ModelList {
    pub models: Vec<Model>,
    endpoints: HashMap<String, Vec<Protocol>>,
    picks: Vec<String>,
    waiting: HashSet<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Offered {
    id: String,
    name: String,
    vendor: String,
    model_picker_enabled: bool,
    model_picker_category: String,
    is_chat_default: bool,
    is_chat_fallback: bool,
    supported_endpoints: Vec<String>,
    billing: Option<Billing>,
    capabilities: Capabilities,
    policy: Option<Policy>,
}
#[derive(Deserialize)]
struct Billing {
    is_premium: bool,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Capabilities {
    #[serde(rename = "type")]
    kind: String,
    supports: Supports,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Supports {
    reasoning_effort: Vec<String>,
    vision: Option<bool>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Policy {
    state: String,
    terms: String,
}

fn apis(paths: &[String]) -> Vec<Protocol> {
    if paths.is_empty() {
        return vec![Protocol::Chat];
    }
    paths
        .iter()
        .filter_map(|path| match path.as_str() {
            "/chat/completions" => Some(Protocol::Chat),
            "/responses" => Some(Protocol::Responses),
            "/v1/messages" => Some(Protocol::Messages),
            _ => None,
        })
        .collect()
}

fn internal(id: &str) -> bool {
    ["copilot-search", "exec-agent", "trajectory"]
        .iter()
        .any(|p| id.starts_with(p))
        || ["-secondary", "-tertiary", "-4th", "-free-auto"]
            .iter()
            .any(|p| id.ends_with(p))
}

impl ModelList {
    pub fn parse(body: &[u8]) -> Result<Self, Error> {
        #[derive(Deserialize)]
        struct List {
            data: Vec<Offered>,
        }
        let list: List = serde_json::from_slice(body).map_err(|_| Error::Network)?;
        let mut out = Self::default();
        let mut picks = Vec::new();
        for m in list.data {
            if m.id.is_empty() || m.capabilities.kind != "chat" {
                continue;
            }
            let offered = apis(&m.supported_endpoints);
            out.endpoints.insert(m.id.clone(), offered.clone());
            if offered.is_empty()
                || internal(&m.id)
                || m.vendor == "Experimental"
                || !m.model_picker_enabled && m.model_picker_category.is_empty()
            {
                continue;
            }
            match m.policy.as_ref() {
                Some(p) if p.state == "enabled" => (),
                None if m.model_picker_enabled => (),
                Some(p) if !p.terms.is_empty() => {
                    out.waiting.insert(m.id.clone());
                }
                _ => continue,
            }
            let free = m.id == "gpt-4.1" || m.billing.is_some_and(|billing| !billing.is_premium);
            if !out.waiting.contains(&m.id) {
                let rank = if m.is_chat_fallback {
                    0
                } else if m.is_chat_default {
                    1
                } else if m.id == "gpt-4.1" {
                    2
                } else if free {
                    3
                } else {
                    4
                };
                picks.push((rank, m.id.clone()));
            }
            out.models.push(Model {
                id: m.id,
                name: m.name,
                image_input: m.capabilities.supports.vision,
                efforts: m.capabilities.supports.reasoning_effort,
                apis: offered,
                free,
                ..Default::default()
            });
        }
        picks.sort_by_key(|(rank, _)| *rank);
        out.picks = picks.into_iter().map(|(_, id)| id).collect();
        if !out.models.iter().any(|m| m.id == AUTO) {
            out.models.push(Model {
                id: AUTO.into(),
                name: "Auto".into(),
                ..Default::default()
            });
        }
        Ok(out)
    }

    pub fn apis(&self, id: &str) -> Option<&[Protocol]> {
        self.endpoints.get(id).map(Vec::as_slice)
    }
    pub fn waiting(&self, id: &str) -> bool {
        self.waiting.contains(id)
    }
    pub fn fallback(&self, exclude: Option<&str>) -> Option<&str> {
        self.picks
            .iter()
            .map(String::as_str)
            .find(|model| Some(*model) != exclude)
    }
}

pub mod auto {
    use super::*;
    use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

    const SESSION_GONE: u8 = 1;
    const MODEL_UNSUPPORTED: u8 = 2;

    pub struct Pick {
        pub model: String,
        pub token: Option<HeaderValue>,
        pub apis: Vec<Protocol>,
        pub until: Timestamp,
        pub feedback: AtomicU8,
    }

    impl Pick {
        pub fn valid(&self, now: Timestamp) -> bool {
            self.until > now && self.feedback.load(Relaxed) == 0
        }
        pub fn excluded(&self) -> Option<&str> {
            (self.feedback.load(Relaxed) == MODEL_UNSUPPORTED).then_some(&self.model)
        }
        pub(crate) fn refuse(&self, body: &[u8]) -> bool {
            let reason = String::from_utf8_lossy(body).to_ascii_lowercase();
            if reason.contains("\"model_not_supported\"")
                || reason.contains("requested model is not supported")
            {
                self.feedback.fetch_max(MODEL_UNSUPPORTED, Relaxed);
                true
            } else if self.token.is_some() && reason.contains("not available for session") {
                self.feedback.fetch_max(SESSION_GONE, Relaxed);
                true
            } else {
                false
            }
        }
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Selected {
        Id(String),
        Model {
            id: String,
            #[serde(default)]
            supported_endpoints: Vec<String>,
        },
    }
    #[derive(Deserialize)]
    struct Reply {
        session_token: String,
        selected_model: Option<Selected>,
        #[serde(default)]
        available_models: Vec<String>,
        #[serde(default)]
        expires_at: i64,
    }

    pub fn request(session: &Session, fixture: Option<Loopback>, legacy: bool) -> Request {
        let (path, version, body): (&[&str], _, _) = if legacy {
            (
                &["models", "session"],
                "2025-10-01",
                r#"{"auto_mode":{"model_hints":["auto"]}}"#,
            )
        } else {
            (&[AUTO], "2026-08-01", r#"{"prompt":"hi","tier":"balance"}"#)
        };
        let mut request = session.request(Method::POST, path, fixture);
        let headers = request.headers_mut();
        headers.insert("x-github-api-version", HeaderValue::from_static(version));
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        *request.body_mut() = Some(body.into());
        request
    }

    pub fn parse(body: &[u8], models: &ModelList, now: Timestamp) -> Result<Pick, Error> {
        let reply: Reply = serde_json::from_slice(body).map_err(|_| Error::Network)?;
        let selected = match reply.selected_model {
            Some(Selected::Id(id)) => (id, vec![]),
            Some(Selected::Model {
                id,
                supported_endpoints,
            }) => (id, supported_endpoints),
            None => Default::default(),
        };
        let (mut model, paths) = selected;
        if model.is_empty() {
            model = reply
                .available_models
                .iter()
                .find(|m| models.apis(m).is_some())
                .or_else(|| reply.available_models.first())
                .cloned()
                .ok_or(Error::Unavailable)?;
        }
        if reply.session_token.is_empty()
            || !reply.session_token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(Error::Network);
        }
        let mut token = HeaderValue::from_str(&reply.session_token).map_err(|_| Error::Network)?;
        token.set_sensitive(true);
        let until = now
            .checked_add(std::time::Duration::from_secs(3600))
            .map_err(|_| Error::Network)?;
        let until = if reply.expires_at > 0 {
            until.min(Timestamp::from_second(reply.expires_at).map_err(|_| Error::Network)?)
        } else {
            until
        };
        if until <= now || model == AUTO {
            return Err(Error::Unavailable);
        }
        let apis = if paths.is_empty() {
            models.apis(&model).unwrap_or(&[Protocol::Chat]).to_vec()
        } else {
            apis(&paths)
        };
        if apis.is_empty() {
            return Err(Error::Unavailable);
        }
        Ok(Pick {
            model,
            apis,
            token: Some(token),
            until,
            feedback: Default::default(),
        })
    }
}

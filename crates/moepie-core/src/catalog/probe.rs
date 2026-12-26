//! Probe targets from one snapshot, including manual picks before discovery.
//! The caller owns dispatch, cancellation, key selection and response handling.
use super::{Entry, Kind, Listing, Preferences, local::Service, overrides::protocols};
use crate::providers::{Protocol, ProviderError, ProviderSettings};
use reqwest::{Method, Request, Url, header::HeaderValue};
use serde_json::{Value, json};

impl Listing {
    /// Prefer exposed models, then the full list. A classifier never supplies
    /// a conversation probe, even when it is the first row of a combined list.
    pub fn probe_model(&self, api: Protocol, prefs: &Preferences) -> Option<&Entry> {
        let rows = || {
            self.exposed
                .iter()
                .chain(&self.available)
                .filter(|e| e.model.kind == Kind::Chat && !prefs.disabled(&e.provider, &e.model.id))
        };
        rows()
            .find(|e| {
                let id = e.model.id.to_ascii_lowercase();
                let name = id.rsplit('/').next().unwrap_or_default();
                match api {
                    Protocol::Chat => !name.starts_with("claude"),
                    Protocol::Messages => name.starts_with("claude"),
                    Protocol::Gemini => id.contains("gemini"),
                    Protocol::Responses => {
                        name.starts_with("gpt-")
                            || name.starts_with("codex")
                            || matches!(name.as_bytes(), [b'o', b'0'..=b'9', ..])
                    }
                }
            })
            .or_else(|| rows().next())
            .map(AsRef::as_ref)
    }

    /// Build unsigned requests for local servers or Remote magpie. A peer's
    /// list already checks decision access. Use `decision_probe` only for an
    /// explicit model test. Send peer requests through `send_remote`.
    pub fn endpoint_probes(
        &self,
        p: &ProviderSettings,
        prefs: &Preferences,
    ) -> Result<Vec<Request>, ProviderError> {
        if !peer_or_local(p) {
            return Err(ProviderError::Endpoint);
        }
        let mut requests = vec![];
        for api in protocols(p) {
            let Some(e) = self.probe_model(api, prefs) else {
                continue;
            };
            if e.provider != p.id {
                return Err(ProviderError::Models);
            }
            let model = &e.upstream;
            let base = p.endpoints.get(api).ok_or(ProviderError::Endpoint)?;
            let (suffix, body) = match api {
                Protocol::Chat | Protocol::Messages => (
                    if api == Protocol::Chat {
                        "/chat/completions"
                    } else {
                        "/v1/messages"
                    },
                    json!({"model":model,"messages":[{"role":"user","content":"hi"}],"max_tokens":16}),
                ),
                Protocol::Responses => (
                    "/responses",
                    json!({"model":model,"input":[{"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]}],"max_output_tokens":16}),
                ),
                Protocol::Gemini => {
                    let mut url = Url::parse(base).map_err(|_| ProviderError::Endpoint)?;
                    url.path_segments_mut()
                        .map_err(|_| ProviderError::Endpoint)?
                        .pop_if_empty()
                        .push("models")
                        .push(&format!("{model}:generateContent"));
                    requests.push(post(url.as_str(),json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}],"generationConfig":{"maxOutputTokens":16}}))?);
                    continue;
                }
            };
            requests.push(post(
                &format!("{}{suffix}", base.trim_end_matches('/')),
                body,
            )?);
        }
        Ok(requests)
    }
    pub fn decision_probe(
        &self,
        p: &ProviderSettings,
        model: &str,
        prefs: &Preferences,
    ) -> Result<Request, ProviderError> {
        let e = self
            .decision(model)
            .filter(|e| e.provider == p.id && !prefs.disabled(&p.id, model))
            .ok_or(ProviderError::Models)?;
        let base = p
            .decision_base()
            .filter(|_| peer_or_local(p))
            .ok_or(ProviderError::Endpoint)?;
        system_one(base, &e.upstream)
    }
}

impl ProviderSettings {
    /// Decision-only providers also accept an explicitly named model before
    /// their first successful discovery.
    pub fn decisions_only(&self) -> bool {
        super::decisions_only(self)
    }
    pub(crate) fn decision_question(&self, model: &str) -> Result<Request, ProviderError> {
        system_one(self.decision_base().ok_or(ProviderError::Endpoint)?, model)
    }
}
fn system_one(base: &str, model: &str) -> Result<Request, ProviderError> {
    post(
        &format!("{}/systemone", base.trim_end_matches('/')),
        json!({"model":model,"state":{"text":"ping"},"questions":{"ok":{"type":"noul","instructions":"Is this a test?"}}}),
    )
}
fn peer_or_local(p: &ProviderSettings) -> bool {
    p.is_remote() || Service::of(p).is_some() || p.preset.as_deref() == Some("lmstudio")
}
fn post(at: &str, body: Value) -> Result<Request, ProviderError> {
    let url = super::transport::url(at).map_err(|_| ProviderError::Endpoint)?;
    let mut req = Request::new(Method::POST, url);
    req.headers_mut()
        .insert("content-type", HeaderValue::from_static("application/json"));
    *req.body_mut() = Some(body.to_string().into());
    Ok(req)
}

//! Explicit administrator probes. Return only structured status, never an
//! upstream error string, request headers, URLs or the response body.
use super::{
    Conversation, Protocol, Provider, ProviderSettings,
    vertex::{Vertex, VertexClient},
};
use crate::{
    catalog::{Outbound, Snapshot},
    clock::Timestamp,
    routes::groups,
};
use moepie_protocol::quirks::{Auth, Rules};
use serde_json::json;
use std::time::{Duration, Instant};

pub struct Probe<'a> {
    pub http: &'a dyn Outbound,
    pub vertex: &'a VertexClient,
    pub catalog: &'a Snapshot,
    pub groups: &'a groups::Snapshot,
    pub now: Timestamp,
}
pub struct ResultRow {
    pub protocol: Option<Protocol>,
    pub model: String,
    pub elapsed: Duration,
    pub status: Option<u16>,
    pub available: bool,
}

impl Probe<'_> {
    pub async fn test(
        &self,
        p: &ProviderSettings,
        client: &str,
        models: &[String],
    ) -> Vec<ResultRow> {
        let mut out = Vec::new();
        let apis = [
            Protocol::Chat,
            Protocol::Responses,
            Protocol::Messages,
            Protocol::Gemini,
        ];
        let supported = |api: &Protocol| p.endpoints.get(*api).is_some();
        let selected = match client {
            "codex" => [Protocol::Responses, Protocol::Chat]
                .into_iter()
                .find(supported),
            "claude-code" => Some(Protocol::Messages).filter(supported),
            _ => None,
        };
        let listing = self.catalog.listing(&p.id);
        if models.is_empty() {
            let enabled = |id: &str| !self.groups.model_disabled(&p.id, id);
            let fallback = p
                .models
                .iter()
                .find(|m| enabled(m))
                .map(String::as_str)
                .unwrap_or_default();
            let model = listing
                .and_then(|l| {
                    l.exposed
                        .iter()
                        .chain(&l.available)
                        .find(|m| enabled(&m.model.id))
                })
                .map_or(fallback, |e| e.model.id.as_str());
            if !client.is_empty() {
                out.push(self.one(p, selected, model).await);
            } else if p.is_vertex() {
                out.push(self.one(p, Some(Protocol::Gemini), "").await);
            } else {
                for api in apis.into_iter().filter(supported) {
                    out.push(self.one(p, Some(api), model).await);
                }
            }
        }
        for raw in models {
            let id = raw.strip_prefix(&format!("{}/", p.id)).unwrap_or(raw);
            let entry = self.catalog.lookup(&format!("{}/{id}", p.id));
            let api = if !client.is_empty() {
                selected
            } else if p.is_vertex() {
                Some(Vertex::protocol(id))
            } else {
                entry
                    .and_then(|e| e.preferred_api)
                    .filter(supported)
                    .or_else(|| {
                        moepie_protocol::claude_model(id)
                            .then_some(Protocol::Messages)
                            .filter(supported)
                    })
                    .or_else(|| apis.into_iter().find(supported))
            };
            out.push(self.one(p, api, id).await);
        }
        out
    }
    async fn one(
        &self,
        p: &ProviderSettings,
        protocol: Option<Protocol>,
        model: &str,
    ) -> ResultRow {
        let start = Instant::now();
        let mut row = ResultRow {
            protocol,
            model: model.to_owned(),
            status: None,
            available: false,
            elapsed: Duration::ZERO,
        };
        let Some(api) = protocol else { return row };
        if p.account_only || self.groups.model_disabled(&p.id, model) {
            return row;
        }
        let Some(mut response) = self.request(p, api, model).await else {
            return row;
        };
        row.status = Some(response.status().as_u16());
        if response.status().is_success() {
            let mut data = vec![];
            while let Ok(Some(chunk)) = response.chunk().await {
                if data.len() + chunk.len() > 1024 * 1024 {
                    break;
                }
                data.extend_from_slice(&chunk);
                if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&data) {
                    row.available = value.is_object()
                        && value["error"].is_null()
                        && [
                            "choices",
                            "output",
                            "output_text",
                            "content",
                            "candidates",
                            "response",
                        ]
                        .iter()
                        .any(|k| !value[k].is_null());
                    break;
                }
            }
        }
        row.elapsed = start.elapsed();
        row
    }
    async fn request(
        &self,
        p: &ProviderSettings,
        api: Protocol,
        id: &str,
    ) -> Option<reqwest::Response> {
        let entry = self.catalog.lookup(&format!("{}/{id}", p.id));
        let model = entry.map_or(id, |e| e.upstream.as_str());
        if let Some(v) = p.vertex().ok()? {
            let req = if model.is_empty() {
                v.default_probe()
            } else {
                v.probe(model)
            }
            .ok()?;
            return self.vertex.send(p, req, Conversation::default()).await.ok();
        }
        let listing = self.catalog.listing(&p.id);
        let key = p.enabled_keys(self.now).find(|k| {
            k.protocol.is_none_or(|wire| wire == api)
                && k.models
                    .as_ref()
                    .is_none_or(|ids| ids.is_empty() || ids.iter().any(|s| s == id || s == model))
                && listing.zip(entry).is_none_or(|(l, e)| l.serves(k, e))
        });
        if key.is_none() && !p.keys.is_empty() {
            return None;
        }
        let proxy = key.map_or(p.proxy.as_deref(), |k| p.proxy_for(k));
        let target = Provider::selected(p, key, None)?;
        let (url, payload) = match api {
            Protocol::Chat => (
                target.chat.clone()?,
                json!({"model":model,"messages":[{"role":"user","content":"hi"}],"max_tokens":16}),
            ),
            Protocol::Responses => (
                target.responses.clone()?,
                json!({"model":model,"input":"hi","max_output_tokens":16,"store":false}),
            ),
            Protocol::Messages => (
                target.anthropic.clone()?,
                json!({"model":model,"messages":[{"role":"user","content":"hi"}],"max_tokens":16}),
            ),
            Protocol::Gemini => {
                let mut u = target.gemini.clone()?;
                u.path_segments_mut()
                    .ok()?
                    .push(&format!("{model}:generateContent"));
                (
                    u,
                    json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}],"generationConfig":{"maxOutputTokens":16}}),
                )
            }
        };
        let rules = Rules::new(
            url.host_str()?,
            p.preset.as_deref().unwrap_or_default(),
            model,
        );
        let http = self.http.for_request(&url, proxy).await.ok()?.into_client();
        let body = payload.to_string();
        let bytes = p
            .with_extra_body(body.as_bytes(), Conversation::default())
            .ok()?;
        let mut req = http
            .post(url.clone())
            .timeout(Duration::from_secs(30))
            .header("content-type", "application/json")
            .body(bytes.into_owned());
        if api == Protocol::Messages {
            req = req.header("anthropic-version", "2023-06-01");
        }
        if let Some(key) = target.key() {
            let auth = match (rules.auth(api), p.auth_header.as_deref()) {
                (Auth::Both, Some("bearer")) => Auth::Bearer,
                (Auth::Both, Some("x-api-key")) => Auth::ApiKey,
                (auth, _) => auth,
            };
            if matches!(auth, Auth::Both | Auth::Bearer) {
                req = req.bearer_auth(key);
            }
            req = match auth {
                Auth::Both | Auth::ApiKey => req.header("x-api-key", key),
                Auth::Google => req.header("x-goog-api-key", key),
                Auth::Azure => req.header("api-key", key),
                Auth::Bearer => req,
            };
        }
        for (k, v) in rules.client_headers() {
            req = req.header(*k, *v);
        }
        for (k, v) in p.request_headers(Conversation::default()) {
            req = req.header(k, v);
        }
        req.send().await.ok()
    }
}

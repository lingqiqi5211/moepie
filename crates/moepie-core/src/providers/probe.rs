//! Explicit administrator probes. Return only structured status, never an
//! upstream error string, request headers, URLs or the response body.
use super::{
    Conversation, Protocol, Provider, ProviderKey, ProviderSettings, client_shapes,
    vertex::{Vertex, VertexClient},
};
use crate::{
    catalog::{Discovery, Fetcher, Listing, ListingSource, Outbound, Snapshot},
    clock::Timestamp,
    routes::groups,
};
use moepie_protocol::{
    quirks::{Auth, Rules},
    sse::{Format, Frames, event},
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub struct Probe<'a> {
    pub http: &'a dyn Outbound,
    pub vertex: &'a VertexClient,
    pub catalog: &'a Snapshot,
    pub groups: &'a groups::Snapshot,
    pub now: Timestamp,
    /// Gateway-captured features for Claude Code relay tests.
    pub client_headers: Option<&'a HeaderMap>,
}
pub struct ResultRow {
    pub protocol: Option<Protocol>,
    pub model: String,
    pub elapsed: Duration,
    pub status: Option<u16>,
    pub available: bool,
}

#[derive(Clone, Copy)]
enum Client<'a> {
    Plain,
    Codex,
    Claude(&'a HeaderMap),
}

impl Probe<'_> {
    #[doc(hidden)]
    pub fn claude_relay(p: &ProviderSettings, now: Timestamp) -> bool {
        !p.account_only
            && !p.decisions_only()
            && !p.is_vertex()
            && !p.is_remote()
            && p.enabled_keys(now).any(|key| claude_target(p, key))
    }

    /// Shared overall deadline, including discovery, for a CLI or API test.
    pub fn timeout(models: &[String]) -> Duration {
        Duration::from_secs(if models.is_empty() { 30 } else { 90 })
    }

    /// Probe the current upstream list without editing the administrator's
    /// picks or publishing a partial refresh to the live cache.
    async fn discover(&self, p: &ProviderSettings) -> Option<Listing> {
        let (prefs, db) = self.groups.catalog_sources();
        let options = Discovery::read(p).ok()?;
        let result = Fetcher::new(self.http)
            .fetch(p, db, None, self.now)
            .await
            .ok()?;
        let source = ListingSource {
            p,
            d: &options,
            prefs,
            db,
        };
        Some(Listing::build(source, Some(&result.live), self.now))
    }

    pub async fn test(
        &self,
        p: &ProviderSettings,
        client: &str,
        models: &[String],
    ) -> Vec<ResultRow> {
        let mut out = Vec::new();
        let shape = self.client_headers.and_then(client_shapes::filter);
        let client = match client {
            "codex" => Client::Codex,
            "claude-code" if Self::claude_relay(p, self.now) => {
                let Some(headers) = &shape else {
                    return out;
                };
                Client::Claude(headers)
            }
            "" => Client::Plain,
            _ => return out,
        };
        let simulate = !matches!(client, Client::Plain);
        let apis = [
            Protocol::Chat,
            Protocol::Responses,
            Protocol::Messages,
            Protocol::Gemini,
        ];
        let supported = |api: &Protocol| p.endpoints.get(*api).is_some();
        let selected = match client {
            Client::Codex => [Protocol::Responses, Protocol::Chat]
                .into_iter()
                .find(supported),
            Client::Claude(_) => Some(Protocol::Messages),
            Client::Plain => None,
        };
        if models.is_empty() && p.decisions_only() && !simulate {
            let start = Instant::now();
            let fresh = self.discover(p).await;
            let first = fresh.as_ref().and_then(|l| l.decisions.first());
            return vec![ResultRow {
                protocol: None,
                model: first.map_or_else(|| "decide".into(), |e| e.model.id.clone()),
                elapsed: start.elapsed(),
                status: first.map(|_| 200),
                available: first.is_some(),
            }];
        }
        if models.is_empty() {
            let fresh = if p.is_vertex() || p.account_only {
                None
            } else {
                self.discover(p).await
            };
            let listing = fresh.as_ref().or_else(|| self.catalog.listing(&p.id));
            let (prefs, _) = self.groups.catalog_sources();
            let preferred = |api| {
                listing
                    .and_then(|l| l.probe_model(api, prefs))
                    .map(|e| e.model.id.as_str())
                    .or_else(|| {
                        p.models
                            .iter()
                            .find(|m| !self.groups.model_disabled(&p.id, m))
                            .map(String::as_str)
                    })
                    .unwrap_or_default()
            };
            if simulate {
                let model = selected.map_or("", preferred);
                out.push(self.one(p, selected, model, client).await);
            } else if let Ok(Some(vertex)) = p.vertex() {
                let model = vertex
                    .models()
                    .into_iter()
                    .find(|id| Vertex::protocol(id) == Protocol::Gemini)
                    .unwrap_or_default();
                out.push(self.one(p, Some(Protocol::Gemini), &model, client).await);
            } else {
                for api in apis.into_iter().filter(supported) {
                    out.push(self.one(p, Some(api), preferred(api), client).await);
                }
            }
        }
        for raw in models {
            let id = raw.strip_prefix(&format!("{}/", p.id)).unwrap_or(raw);
            let entry = self.catalog.lookup(&format!("{}/{id}", p.id));
            let api = if simulate {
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
            out.push(self.one(p, api, id, client).await);
        }
        out
    }
    async fn one(
        &self,
        p: &ProviderSettings,
        protocol: Option<Protocol>,
        model: &str,
        client: Client<'_>,
    ) -> ResultRow {
        let start = Instant::now();
        let mut row = ResultRow {
            protocol,
            model: model.to_owned(),
            status: None,
            available: false,
            elapsed: Duration::ZERO,
        };
        if model.is_empty() || p.account_only || self.groups.model_disabled(&p.id, model) {
            return row;
        }
        let decision = p.decisions_only();
        let response = match protocol {
            None if decision && matches!(client, Client::Plain) => self.question(p, model).await,
            Some(api) => self.request(p, api, model, client).await,
            None => None,
        };
        let Some(response) = response else {
            return row;
        };
        row.status = Some(response.status().as_u16());
        row.available = if decision {
            response.status() == reqwest::StatusCode::OK && decision_answer(response).await
        } else {
            response.status().is_success() && answered(response).await
        };
        row.elapsed = start.elapsed();
        row
    }
    async fn question(&self, p: &ProviderSettings, model: &str) -> Option<reqwest::Response> {
        let key = p.enabled_keys(self.now).find(|k| {
            k.protocol.is_none_or(|wire| wire == Protocol::Chat)
                && k.models
                    .as_ref()
                    .is_none_or(|ids| ids.is_empty() || ids.iter().any(|m| m == model))
        });
        if key.is_none() && !p.keys.is_empty() {
            return None;
        }
        let mut req = p.decision_question(model).ok()?;
        let proxy = key.map_or(p.proxy.as_deref(), |k| p.proxy_for(k));
        if let Some(k) = key {
            let mut value = HeaderValue::from_str(&format!("Bearer {}", k.secret())).ok()?;
            value.set_sensitive(true);
            req.headers_mut().insert("authorization", value);
        }
        overrides(req.headers_mut(), p)?;
        *req.timeout_mut() = Some(Duration::from_secs(30));
        self.http.execute_for(req, proxy, p.tls_policy()).await.ok()
    }
    async fn request(
        &self,
        p: &ProviderSettings,
        api: Protocol,
        id: &str,
        client: Client<'_>,
    ) -> Option<reqwest::Response> {
        let entry = self.catalog.lookup(&format!("{}/{id}", p.id));
        let model = entry.map_or(id, |e| e.upstream.as_str());
        if let Some(v) = p.vertex().ok()? {
            let req = v.probe(model).ok()?;
            return self.vertex.send(p, req, Conversation::default()).await.ok();
        }
        let listing = self.catalog.listing(&p.id);
        let key = p
            .enabled_keys(self.now)
            .filter(|k| {
                k.protocol.is_none_or(|wire| wire == api)
                    && k.models.as_ref().is_none_or(|ids| {
                        ids.is_empty() || ids.iter().any(|s| s == id || s == model)
                    })
                    && listing.zip(entry).is_none_or(|(l, e)| l.serves(k, e))
                    && (!matches!(client, Client::Claude(_)) || claude_target(p, k))
            })
            .min_by_key(|k| k.protocol.is_none());
        if key.is_none() && !p.keys.is_empty() {
            return None;
        }
        let proxy = key.map_or(p.proxy.as_deref(), |k| p.proxy_for(k));
        let target = Provider::selected(p, key, None)?;
        let (url, mut payload) = question_body(&target, api, model)?;
        let rules = Rules::new(
            url.host_str()?,
            p.preset.as_deref().unwrap_or_default(),
            model,
        );
        let simulate = !matches!(client, Client::Plain);
        if simulate {
            payload["stream"] = json!(true);
        }
        let body = payload.to_string();
        let bytes = p
            .with_extra_body(body.as_bytes(), Conversation::default())
            .ok()?;
        let mut req = reqwest::Request::new(reqwest::Method::POST, url.clone());
        *req.timeout_mut() = Some(Duration::from_secs(30));
        *req.body_mut() = Some(bytes.into_owned().into());
        let headers = req.headers_mut();
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        if simulate {
            headers.insert(
                "accept",
                HeaderValue::from_static("application/json, text/event-stream"),
            );
        }
        match client {
            Client::Codex => {
                headers.insert("originator", HeaderValue::from_static("codex_cli_rs"));
            }
            Client::Claude(shape) => headers.extend(shape.clone()),
            Client::Plain => {}
        }
        if api == Protocol::Messages {
            headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        }
        if p.is_remote() {
            return p
                .send_remote(self.http, key, req, Conversation::default())
                .await
                .ok();
        }
        if let Some(key) = target.key() {
            let auth = match (rules.auth(api), p.auth_header.as_deref()) {
                (Auth::Both, Some("bearer")) => Auth::Bearer,
                (Auth::Both, Some("x-api-key")) => Auth::ApiKey,
                (auth, _) => auth,
            };
            if matches!(auth, Auth::Both | Auth::Bearer) {
                let mut value = HeaderValue::from_str(&format!("Bearer {key}")).ok()?;
                value.set_sensitive(true);
                headers.insert("authorization", value);
            }
            if let Some(name) = match auth {
                Auth::Both | Auth::ApiKey => Some("x-api-key"),
                Auth::Google => Some("x-goog-api-key"),
                Auth::Azure => Some("api-key"),
                Auth::Bearer => None,
            } {
                let mut value = HeaderValue::from_str(key).ok()?;
                value.set_sensitive(true);
                headers.insert(name, value);
            }
        }
        for (k, v) in rules.client_headers() {
            headers.append(*k, HeaderValue::from_str(v).ok()?);
        }
        overrides(headers, p)?;
        self.http.execute_for(req, proxy, p.tls_policy()).await.ok()
    }
}

fn claude_target(p: &ProviderSettings, key: &ProviderKey) -> bool {
    if key.protocol.is_some_and(|wire| wire != Protocol::Messages) {
        return false;
    }
    let Some(url) = Provider::selected(p, Some(key), None).and_then(|target| target.anthropic)
    else {
        return false;
    };
    let Some(host) = url.host_str().map(|host| host.trim_end_matches('.')) else {
        return false;
    };
    let preset = p.preset.as_deref().unwrap_or_default();
    let rules = Rules::new(host, preset, "");
    rules.client_headers().is_empty()
        && !rules.is_bedrock()
        && preset != "azure"
        && !moepie_protocol::vendor::azure(host)
        && !["anthropic.com", "claude.ai", "claude.com", "googleapis.com"]
            .into_iter()
            .any(|domain| {
                host == domain
                    || host
                        .strip_suffix(domain)
                        .is_some_and(|prefix| prefix.ends_with('.'))
            })
}

fn question_body(target: &Provider, api: Protocol, model: &str) -> Option<(reqwest::Url, Value)> {
    Some(match api {
        Protocol::Chat | Protocol::Messages => (
            if api == Protocol::Chat {
                target.chat.clone()?
            } else {
                target.anthropic.clone()?
            },
            json!({"model":model,"messages":[{"role":"user","content":"hi"}],"max_tokens":16}),
        ),
        Protocol::Responses => (
            target.responses.clone()?,
            json!({"model":model,"input":"hi","max_output_tokens":16,"store":false}),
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
    })
}

fn overrides(headers: &mut HeaderMap, p: &ProviderSettings) -> Option<()> {
    for (name, value) in p.request_headers(Conversation::default()) {
        let name = HeaderName::from_bytes(name.as_bytes()).ok()?;
        let mut value = HeaderValue::from_str(&value).ok()?;
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    Some(())
}

const MAX_ANSWER: usize = 1024 * 1024;

async fn decision_answer(mut response: reqwest::Response) -> bool {
    let mut data = Vec::new();
    while let Ok(chunk) = response.chunk().await {
        let Some(bytes) = chunk else {
            return serde_json::from_slice::<Value>(&data)
                .is_ok_and(|v| v["answers"].as_object().is_some_and(|a| !a.is_empty()));
        };
        if data.len() + bytes.len() > MAX_ANSWER {
            return false;
        }
        data.extend_from_slice(&bytes);
    }
    false
}

fn usable(data: &[u8], stream: bool) -> Option<bool> {
    let value: serde_json::Value = serde_json::from_slice(data).ok()?;
    if !value.is_object()
        || !value["error"].is_null()
        || matches!(value["type"].as_str(), Some("error" | "response.failed"))
    {
        return Some(false);
    }
    if !stream {
        return Some(
            ["choices", "output", "output_text", "content", "candidates"]
                .iter()
                .any(|k| nonempty(&value[k])),
        );
    }
    let kind = value["type"].as_str().unwrap_or_default();
    let delta = value["choices"].as_array().is_some_and(|choices| {
        choices.iter().any(|choice| {
            ["content", "reasoning", "reasoning_content", "tool_calls"]
                .iter()
                .any(|k| nonempty(&choice["delta"][k]))
        })
    });
    (delta
        || matches!(
            kind,
            "content_block_start" | "content_block_delta" | "response.output_item.added"
        )
        || kind.starts_with("response.") && kind.ends_with(".delta"))
    .then_some(true)
}
fn nonempty(value: &Value) -> bool {
    match value {
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        _ => false,
    }
}

async fn answered(mut response: reqwest::Response) -> bool {
    let mut frames = Frames::default();
    let mut data = vec![];
    let mut result = None;
    while let Ok(chunk) = response.chunk().await {
        if let Some(bytes) = &chunk {
            if data.len() + bytes.len() > MAX_ANSWER {
                return false;
            }
            data.extend_from_slice(bytes);
        }
        if frames
            .read(chunk.as_deref(), |record| {
                let e = event(record, Format::Joined);
                result = if e.name == Some("error") {
                    Some(false)
                } else {
                    usable(&e.data, true)
                };
                Ok(result.is_some())
            })
            .is_err()
        {
            return false;
        }
        if let Some(available) = result {
            return available;
        }
        if chunk.is_none() {
            return usable(&data, false) == Some(true);
        }
    }
    false
}

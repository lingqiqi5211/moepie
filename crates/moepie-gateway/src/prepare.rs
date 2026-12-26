//! Turn a single resolved request into a replayable HTTP attempt.
use crate::{
    Gateway, GatewayError, chat::Ask, history::Pending, send::Backend, translate::Tools, vendor,
};
use axum::{
    body::Bytes,
    http::{StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
};
use moepie_core::providers::{Model, Provider};
use moepie_protocol::{Protocol, quirks::Rules, request, textcalls::Names};

mod route;
pub(super) use route::{Encoding, route};
pub(super) struct Prepared<'a> {
    pub encoding: route::Encoding<'a>,
    pub backend: Backend,
    pub body: Bytes,
    pub delta: Option<Bytes>,
    pub delivery: Delivery<'a>,
}

#[derive(Clone, Copy)]
pub(crate) struct ChatShape(Option<u64>);
impl ChatShape {
    pub fn apply(self, body: Vec<u8>) -> Vec<u8> {
        match self.0 {
            Some(limit) => moepie_protocol::quirks::zen_free::chat_body(&body, limit),
            None => body,
        }
    }
}
impl Prepared<'_> {
    /// A body edit invalidates the native history delta and may reorder fields.
    pub fn replace(&mut self, body: Vec<u8>) {
        self.body = self.encoding.chat.apply(body).into();
        self.delta = None;
    }
}

pub(super) struct Delivery<'a> {
    pub provider: &'a std::sync::Arc<Provider>,
    pub dest: Protocol,
    pub tools: Tools,
    pub repairs: moepie_protocol::reply::Repairs,
    pub zen_free: Option<moepie_protocol::quirks::zen_free::Events>,
    pub recall: Option<crate::recall::Tap>,
    pub pending: Option<Pending>,
}
impl Delivery<'_> {
    pub(super) fn translated(&self) -> bool {
        matches!(self.tools, Tools::Cross(..))
    }
}

pub(super) fn select<'a>(
    model: &'a moepie_core::providers::Model,
    client: Protocol,
    usable: impl Fn(Protocol) -> bool,
) -> Option<(Protocol, &'a reqwest::Url, Rules<'a>)> {
    use Protocol::{Chat, Gemini, Messages, Responses};
    let p = &model.provider;
    let rules =
        |u: &'a reqwest::Url| Rules::new(u.host_str().unwrap_or_default(), "", &model.upstream);
    let chat = p.chat.as_ref().map(rules);
    let responses = p.responses.as_ref().map(rules);
    let preferred = if let Some(wire) = chat.into_iter().chain(responses).find_map(Rules::preferred)
    {
        wire
    } else if moepie_protocol::claude_model(&model.upstream) && p.anthropic.is_some() {
        Messages
    } else {
        client
    };
    [preferred, Chat, Responses, Messages, Gemini]
        .into_iter()
        .filter(|wire| usable(*wire))
        .find_map(|wire| {
            let url = match wire {
                Chat => &p.chat,
                Responses => &p.responses,
                Messages => &p.anthropic,
                Gemini => &p.gemini,
            };
            let url = url.as_ref()?;
            let selected = match wire {
                Chat => chat?,
                Responses => responses?,
                _ => rules(url),
            };
            Some((wire, url, selected))
        })
}

struct Endpoint<'a> {
    model: &'a Model,
    dest: Protocol,
    url: &'a reqwest::Url,
    rules: Rules<'a>,
}

fn endpoint<'a>(
    model: &'a Model,
    ask: &Ask<'_>,
    usable: impl Fn(Protocol) -> bool,
) -> Option<Endpoint<'a>> {
    let (client, stream, body) = (ask.protocol, ask.stream, ask.body);
    let provider = &model.provider;
    // generateContent assembles an upstream stream. Prefer the normal
    // translation order unless the request needs Gemini's image settings.
    let preferred =
        if client == Protocol::Gemini && !stream && !moepie_protocol::gemini::image_config(body) {
            Protocol::Chat
        } else {
            client
        };
    let (dest, url, rules) = select(model, preferred, usable)?;
    let rules = if dest == Protocol::Messages {
        rules.messages_endpoint(
            provider.chat.as_ref().and_then(|u| u.host_str()),
            provider.responses.as_ref().and_then(|u| u.host_str()),
        )
    } else {
        rules
    };
    Some(Endpoint {
        model,
        dest,
        url,
        rules,
    })
}

pub(super) struct Options<'a> {
    pub candidate: &'a crate::plan::Candidate,
    pub session: &'a crate::session::Session,
    pub preferred_api: Option<Protocol>,
    pub output: u64,
    pub supports_high: bool,
    pub effort: &'a str,
    pub fixed: bool,
    pub levels: &'a [String],
    pub cache: Option<String>,
    pub zen: crate::zen_free::CatalogFacts,
}
impl Options<'_> {
    pub(super) fn translated_input(
        &self,
        client: Protocol,
        dest: Protocol,
        body: &[u8],
    ) -> Result<moepie_protocol::ir::Request, request::InputError> {
        // Apply the Messages budget before decoding. A small output limit may
        // leave no room for thinking, even when the route requests it.
        let adjusted = (client == Protocol::Messages && !self.effort.is_empty())
            .then(|| apply_effort(body.to_vec(), client, self));
        let mut ir = request::for_upstream(client, dest, adjusted.as_deref().unwrap_or(body))?;
        if !self.effort.is_empty() && client != Protocol::Messages {
            ir.effort = Some(self.effort.to_owned());
            if self.fixed {
                ir.thinking = Some(self.effort != "none");
            }
        }
        if matches!(dest, Protocol::Chat | Protocol::Responses) {
            // The IR normalizes none to low. Preserve an absent level for
            // disabled Messages and use a real off level when advertised.
            if ir.thinking == Some(false) {
                ir.effort = self.translated_off(ir.effort.as_deref());
            }
            if ir.cache_key.is_none() {
                ir.cache_key.clone_from(&self.cache);
            }
        }
        Ok(ir)
    }
    fn translated_off(&self, original: Option<&str>) -> Option<String> {
        if self.levels.iter().any(|s| s == "none") {
            Some("none".into())
        } else {
            original.map(|_| moepie_core::catalog::nearest_effort("low", self.levels).into())
        }
    }
    pub(super) fn headers(&self, mut request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.candidate.provider.is_remote() {
            return request;
        }
        for (name, value) in self
            .candidate
            .provider
            .request_headers(self.session.conversation())
        {
            if !name.to_ascii_lowercase().starts_with("x-magpie-")
                && !name.eq_ignore_ascii_case("x-moepie-trail")
            {
                request = request.header(name, value);
            }
        }
        request
    }
    pub(super) fn extra(
        &self,
        payload: Vec<u8>,
        client: Protocol,
    ) -> Result<Vec<u8>, Box<Response>> {
        match self
            .candidate
            .provider
            .with_extra_body(&payload, self.session.conversation())
        {
            Ok(std::borrow::Cow::Borrowed(_)) => Ok(payload),
            Ok(std::borrow::Cow::Owned(b)) => Ok(b),
            Err(_) => Err(Box::new(crate::failure(
                StatusCode::BAD_GATEWAY,
                "invalid provider options",
                client,
            ))),
        }
    }
    pub(super) fn conversation(&self) -> moepie_core::providers::Conversation<'_> {
        self.session.conversation()
    }
}
impl crate::session::Session {
    pub(crate) fn conversation(&self) -> moepie_core::providers::Conversation<'_> {
        moepie_core::providers::Conversation {
            session: &self.turn_id,
            thread: &self.thread_id,
            subagent: self.agent.as_deref().unwrap_or_default(),
        }
    }
}
pub(super) fn native(ask: &Ask<'_>, model: &str, opts: &Options<'_>) -> Vec<u8> {
    let payload = match ask.input {
        Some(input) => input.native(model, ask.protocol),
        None => ask.body.to_vec(),
    };
    if ask.protocol == Protocol::Gemini && !opts.effort.is_empty() {
        request::gemini::with_effort(payload, model, opts.effort, opts.supports_high)
    } else {
        apply_effort(payload, ask.protocol, opts)
    }
}
fn rewrite(
    e: &Endpoint<'_>,
    ask: &Ask<'_>,
    opts: &Options<'_>,
    encoding: &mut route::Encoding<'_>,
    zen_ctx: Option<&moepie_protocol::quirks::zen_free::RequestContext<'_>>,
) -> Result<
    (
        Vec<u8>,
        Tools,
        Option<moepie_protocol::quirks::zen_free::Events>,
    ),
    Box<Response>,
> {
    let (client, stream, body) = (ask.protocol, ask.stream, ask.body);
    let Endpoint {
        model, dest, rules, ..
    } = *e;
    let load = |key: &str| model.provider.signatures.as_ref()?.load(key);
    let error = |status, message| Err(Box::new(crate::failure(status, message, client)));
    let native_request = zen_ctx.is_none()
        && dest == client
        && (stream
            || match client {
                Protocol::Gemini => false,
                Protocol::Chat => !rules.collect_chat(),
                _ => true,
            });
    let (payload, tools, zen_events) = if native_request {
        let payload = native(ask, &model.upstream, opts);
        let names = Names::native(client, &payload);
        (payload, crate::translate::Tools::Native(names), None)
    } else {
        let mut ir = match opts.translated_input(client, dest, body) {
            Ok(ir) => ir,
            Err(request::InputError::PreviousResponse(id)) => {
                let status = StatusCode::BAD_REQUEST;
                let error = crate::ErrorDetail {
                    kind: crate::error_kind(status).into(),
                    code: Some("previous_response_not_found".into()),
                    param: Some("previous_response_id".into()),
                    message: format!("Previous response with id '{id}' not found."),
                };
                return Err(Box::new(
                    (status, axum::Json(GatewayError { error })).into_response(),
                ));
            }
            Err(request::InputError::ImageHandle) => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "The upstream needs an image URL or data URL instead of a Responses file ID",
                );
            }
            Err(request::InputError::NoCallableTools) => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "no callable tools match allowedFunctionNames",
                );
            }
            Err(request::InputError::Invalid) => {
                return error(StatusCode::BAD_REQUEST, "invalid input for translation");
            }
        };
        // Restore call IDs before encoding, including Google-compatible Chat.
        moepie_protocol::gemini::restore(&mut ir, load);
        if dest == Protocol::Chat && rules.gemini_chat() && ir.thinking == Some(false) {
            ir.off_level =
                Some(moepie_core::catalog::nearest_effort("minimal", opts.levels).into());
        }
        let mut ir = encoding.before_translation(ir);
        let zen_events = if let Some(ctx) = zen_ctx {
            // One name can only be offered, and answered to, once.
            let mut names = std::collections::HashSet::new();
            ir.tools.retain(|tool| names.insert(tool.name.clone()));
            let original = ir.tools.clone();
            match rules.prepare_zen_free(&mut ir, dest, ctx) {
                None => None,
                // Sent without it, the reply would name tools nobody declared.
                Some(plan) => match plan.events(&original) {
                    None => return error(StatusCode::BAD_REQUEST, "invalid tool definition"),
                    events => events,
                },
            }
        } else {
            rules.prepare(&mut ir, dest);
            None
        };
        let (bytes, tools) = encoding.translate(ir, dest, opts.candidate.provider.is_vertex());
        (bytes, tools, zen_events)
    };

    // Construct a fresh request. Neither gateway credentials nor auxiliary
    // headers (cookies, working directories, proxy data) belong at the vendor.
    let payload = encoding.normalize(dest, payload, opts, &model.provider);
    Ok((payload, tools, zen_events))
}

use serde_json::value::{RawValue, to_raw_value};
type Fields<'a> = std::collections::BTreeMap<String, &'a RawValue>;

fn configured_level(fields: &Fields<'_>, key: &str) -> Option<String> {
    let config: Fields<'_> = serde_json::from_str(fields.get(key)?.get()).ok()?;
    serde_json::from_str::<String>(config.get("effort")?.get())
        .ok()
        .filter(|s| !s.is_empty())
}

// Only inspect settings on the turn itself. Tool arguments and chat content
// may contain identical keys, or numbers outside the JSON DOM's range.
fn turn_level(history: &RawValue, responses: bool) -> Option<String> {
    let text = history.get();
    let marker = if responses {
        "configuration_update"
    } else {
        "output_config"
    };
    if !text.contains(marker) && !text.contains("\\u") {
        return None;
    }
    let items: Vec<&RawValue> = serde_json::from_str(text).ok()?;
    items.into_iter().rev().find_map(|raw| {
        let fields: Fields<'_> = serde_json::from_str(raw.get()).ok()?;
        if responses {
            let kind: String = serde_json::from_str(fields.get("type")?.get()).ok()?;
            if kind != "configuration_update" {
                return None;
            }
            configured_level(&fields, "reasoning")
        } else {
            configured_level(&fields, "output_config")
        }
    })
}

impl Prepared<'_> {
    // An absent setting clears the previous level. Only fall back to the
    // request when the wire is unreadable or Gemini carries just a budget.
    pub(super) fn wire_level(&self, body: &[u8]) -> Option<String> {
        let mut fields: Fields<'_> = serde_json::from_slice(body).ok()?;
        // Unified Antigravity sends the generation config at the top level.
        if self.delivery.dest == Protocol::Gemini
            && !fields.contains_key("generationConfig")
            && !fields.contains_key("generation_config")
            && matches!(self.backend, Backend::Account(_))
            && let Some(request) = fields.get("request")
        {
            fields = serde_json::from_str(request.get()).ok()?;
        }
        let object =
            |key: &str| -> Option<Fields<'_>> { serde_json::from_str(fields.get(key)?.get()).ok() };
        let level = |raw: &RawValue| serde_json::from_str::<String>(raw.get()).ok();
        match self.delivery.dest {
            Protocol::Gemini => {
                let Some(config) =
                    object("generationConfig").or_else(|| object("generation_config"))
                else {
                    return Some(String::new());
                };
                let Some(tc) = config
                    .get("thinkingConfig")
                    .or_else(|| config.get("thinking_config"))
                else {
                    return Some(String::new());
                };
                let thinking: Fields<'_> = serde_json::from_str(tc.get()).ok()?;
                if let Some(name) = thinking
                    .get("thinkingLevel")
                    .or_else(|| thinking.get("thinking_level"))
                {
                    return level(name);
                }
                if thinking.contains_key("thinkingBudget")
                    || thinking.contains_key("thinking_budget")
                {
                    return None;
                }
                Some(String::new())
            }
            Protocol::Messages => {
                let Some(thinking) = object("thinking") else {
                    return Some(String::new());
                };
                match thinking.get("type")?.get() {
                    "\"enabled\"" | "\"adaptive\"" => {}
                    // Chat and Responses clients name this level "none".
                    "\"disabled\"" if self.encoding.translated => return Some("none".into()),
                    _ => return Some(String::new()),
                }
                Some(
                    configured_level(&fields, "output_config")
                        .or_else(|| turn_level(fields.get("messages")?, false))
                        .or_else(|| {
                            let tokens = thinking.get("budget_tokens")?.get().parse().ok()?;
                            request::budget_effort(tokens).map(String::from)
                        })
                        .unwrap_or_default(),
                )
            }
            Protocol::Chat => Some(
                fields
                    .get("reasoning_effort")
                    .and_then(|v| level(v))
                    .unwrap_or_default(),
            ),
            Protocol::Responses => Some(
                fields
                    .get("input")
                    .and_then(|input| turn_level(input, true))
                    .or_else(|| configured_level(&fields, "reasoning"))
                    .unwrap_or_default(),
            ),
        }
    }
}

fn with_level(raw: Option<&&RawValue>, effort: &str) -> Option<Box<RawValue>> {
    let mut fields: Fields<'_> = match raw.map(|v| v.get()) {
        None | Some("null") => Fields::new(),
        Some(s) => serde_json::from_str(s).ok()?,
    };
    let level = to_raw_value(effort).ok()?;
    fields.insert("effort".into(), &level);
    to_raw_value(&fields).ok()
}

// A Responses configuration update takes precedence over top-level reasoning.
// Only the last effort change is part of this turn. Preserve opaque item data.
fn last_update(input: &RawValue, effort: &str) -> Option<Box<RawValue>> {
    if !input.get().contains("\"configuration_update\"") {
        return None;
    }
    let mut items: Vec<&RawValue> = serde_json::from_str(input.get()).ok()?;
    for index in (0..items.len()).rev() {
        let Ok(mut item) = serde_json::from_str::<Fields<'_>>(items[index].get()) else {
            continue;
        };
        if item.get("type").map(|s| s.get()) != Some("\"configuration_update\"") {
            continue;
        }
        let Some(reasoning) = item.get("reasoning") else {
            continue;
        };
        let Ok(fields) = serde_json::from_str::<Fields<'_>>(reasoning.get()) else {
            continue;
        };
        if !fields
            .get("effort")
            .is_some_and(|v| v.get().starts_with('"') && v.get().len() > 2)
        {
            continue;
        }
        let updated = with_level(Some(reasoning), effort)?;
        item.insert("reasoning".into(), &updated);
        let value = to_raw_value(&item).ok()?;
        items[index] = &value;
        return to_raw_value(&items).ok();
    }
    None
}

fn message_level(payload: Vec<u8>, level: &str) -> Vec<u8> {
    let Ok(mut fields) = serde_json::from_slice::<Fields<'_>>(&payload) else {
        return payload;
    };
    let old = fields
        .get("thinking")
        .and_then(|v| serde_json::from_str::<serde_json::Value>(v.get()).ok());
    let kind = old
        .as_ref()
        .and_then(|v| v["type"].as_str())
        .unwrap_or_default();
    let level = if level == "minimal" { "low" } else { level };
    let thinking;
    if level == "none" {
        thinking = to_raw_value(&serde_json::json!({"type":"disabled"})).unwrap();
        fields.insert("thinking".into(), &thinking);
        return serde_json::to_vec(&fields).unwrap_or(payload);
    }
    if kind != "adaptive" {
        let mut budget: u64 = match level {
            "low" => 4096,
            "high" => 24000,
            "xhigh" | "max" => 32000,
            _ => 10000,
        };
        if let Some(max) = fields
            .get("max_tokens")
            .and_then(|v| v.get().parse::<u64>().ok())
            .filter(|v| *v > 0)
        {
            budget = budget.min(max - 1);
        }
        if budget < 1024 {
            return payload;
        }
        thinking =
            to_raw_value(&serde_json::json!({"type":"enabled","budget_tokens":budget})).unwrap();
        fields.insert("thinking".into(), &thinking);
    }
    let config = fields.get("output_config");
    let has_level = config
        .and_then(|v| serde_json::from_str::<Fields<'_>>(v.get()).ok())
        .is_some_and(|c| c.contains_key("effort"));
    let updated;
    let beside = level == "max"
        && !fields
            .get("model")
            .and_then(|v| serde_json::from_str::<String>(v.get()).ok())
            .is_some_and(|model| request::budget_only(&model));
    if (kind == "adaptive" || kind == "enabled" && has_level || beside)
        && let Some(value) = with_level(config, level)
    {
        updated = value;
        fields.insert("output_config".into(), &updated);
    }
    serde_json::to_vec(&fields).unwrap_or(payload)
}

pub(super) fn apply_effort(payload: Vec<u8>, wire: Protocol, opts: &Options<'_>) -> Vec<u8> {
    let effort = opts.effort;
    if effort.is_empty() {
        return payload;
    }
    if wire == Protocol::Messages {
        return message_level(payload, effort);
    }
    let Ok(mut fields) = serde_json::from_slice::<Fields<'_>>(&payload) else {
        return payload;
    };
    let level;
    let input;
    match wire {
        Protocol::Chat => {
            level = to_raw_value(effort).expect("string");
            fields.insert("reasoning_effort".into(), &level);
        }
        Protocol::Responses => {
            let Some(reasoning) = with_level(fields.get("reasoning"), effort) else {
                return payload;
            };
            level = reasoning;
            fields.insert("reasoning".into(), &level);
            if let Some(value) = fields.get("input").and_then(|v| last_update(v, effort)) {
                input = value;
                fields.insert("input".into(), &input);
            }
        }
        _ => return payload,
    }
    serde_json::to_vec(&fields).unwrap_or(payload)
}
struct BackendWire<'a> {
    payload: &'a [u8],
    zen: Option<(
        &'a moepie_protocol::quirks::zen_free::RequestContext<'a>,
        u64,
    )>,
}

fn backend(
    g: &Gateway,
    e: &Endpoint<'_>,
    ask: &Ask<'_>,
    opts: &Options<'_>,
    wire: BackendWire<'_>,
) -> Backend {
    let Endpoint {
        model,
        dest,
        url,
        rules,
    } = *e;
    let (headers, beta) = (ask.headers, ask.beta);
    let provider = &model.provider;
    let mut target = url.clone();
    if beta && dest == Protocol::Messages {
        target.query_pairs_mut().append_pair("beta", "true");
    }
    if let Some(path) = rules.mantle_path(url.path()) {
        target.set_path(&path);
    }
    if let Some((ctx, _)) = wire.zen
        && let Some(path) = rules.zen_free_path(target.path(), dest, ctx.zero_cost)
    {
        target.set_path(&path);
    }
    if dest == Protocol::Gemini {
        let name = model
            .upstream
            .strip_prefix("models/")
            .unwrap_or(&model.upstream);
        target
            .path_segments_mut()
            .expect("validated URL")
            .push(&format!("{name}:streamGenerateContent"));
        target.set_query(Some("alt=sse"));
    }
    let transport = vendor::Transport::new(rules, target.path());
    let bili = vendor::bili(target.path(), headers);
    let header_ctx = vendor::HeaderContext {
        key: if opts.candidate.provider.is_remote() {
            None
        } else {
            provider.key()
        },
        body: wire.payload,
        seed_body: if wire.zen.is_some() {
            ask.body
        } else {
            wire.payload
        },
        zen_free: wire.zen.is_some(),
        sessions: wire
            .zen
            .map(|(_, now_ms)| (&g.listener.zen_sessions, g.caller_key(), now_ms)),
    };
    let request = vendor::headers_with(
        (g.post)(&g.client, target),
        rules,
        headers,
        dest,
        header_ctx,
    )
    .headers(bili)
    .header(CONTENT_TYPE, "application/json");
    Backend::Http(opts.headers(request), transport)
}

pub(super) fn prepare<'a>(
    g: &Gateway,
    model: &'a Model,
    ask: &Ask<'_>,
    pending: Option<Pending>,
    opts: Options<'_>,
) -> Result<Prepared<'a>, Box<Response>> {
    let (e, mut encoding) = route::snapshot(g, model, ask, &opts).ok_or_else(|| {
        Box::new(crate::failure(
            StatusCode::BAD_GATEWAY,
            "no configured endpoint",
            ask.protocol,
        ))
    })?;
    let zen_free = e.rules.is_zen_free(e.url.path(), opts.zen.zero_cost);
    if zen_free && !opts.zen.enabled {
        return Err(crate::zen_free::disabled(&model.provider, ask.protocol));
    }
    let now = g.services().clock.now();
    let zen_ctx = zen_free.then(|| crate::zen_free::context(e.url.path(), &opts.zen, now));
    let (payload, tools, zen_events) = rewrite(&e, ask, &opts, &mut encoding, zen_ctx.as_ref())?;
    let payload = opts.extra(payload, ask.protocol)?;
    let provider = &model.provider;
    let dest = e.dest;
    let native = (!zen_free && ask.protocol == Protocol::Responses && dest == ask.protocol)
        .then_some(provider.as_ref());
    let delta = native.and_then(|p| pending.as_ref()?.delta(p, &payload));
    // Only a resolved, qualified name has a user-defined provider prefix.
    let requested = if ask.model == model.id {
        &model.upstream
    } else {
        ask.model
    };
    let recall = e
        .rules
        .recalls(dest, requested)
        .then(|| g.listener.recall.begin(ask, provider));
    let payload = encoding.finish(payload, recall.as_ref());
    let repairs = e.rules.repairs(dest, &payload);
    let now_ms = now.as_millisecond().max(0) as u64;
    Ok(Prepared {
        encoding,
        backend: backend(
            g,
            &e,
            ask,
            &opts,
            BackendWire {
                payload: &payload,
                zen: zen_ctx.as_ref().map(|ctx| (ctx, now_ms)),
            },
        ),
        body: payload.into(),
        delta: delta.map(Into::into),
        delivery: Delivery {
            provider,
            dest,
            tools,
            repairs,
            zen_free: zen_events,
            recall,
            pending,
        },
    })
}

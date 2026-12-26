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

pub(super) struct Prepared<'a> {
    pub backend: Backend,
    pub body: Bytes,
    pub delta: Option<Bytes>,
    pub delivery: Delivery<'a>,
}

pub(super) struct Delivery<'a> {
    pub provider: &'a std::sync::Arc<Provider>,
    pub dest: Protocol,
    pub tools: Tools,
    pub repairs: moepie_protocol::reply::Repairs,
    pub recall: Option<crate::recall::Tap>,
    pub pending: Option<Pending>,
}

fn select<'a>(
    model: &'a moepie_core::providers::Model,
    client: Protocol,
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

fn endpoint<'a>(model: &'a Model, ask: &Ask<'_>) -> Option<Endpoint<'a>> {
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
    let (dest, url, rules) = select(model, preferred)?;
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
    pub supports_high: bool,
    pub effort: String,
    pub cache: Option<String>,
}
impl Options<'_> {
    pub(super) fn headers(&self, mut request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        for (name, value) in self.candidate.provider.request_headers(self.conversation()) {
            if !name.to_ascii_lowercase().starts_with("x-magpie-") {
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
            .with_extra_body(&payload, self.conversation())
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
    fn conversation(&self) -> moepie_core::providers::Conversation<'_> {
        moepie_core::providers::Conversation {
            session: &self.session.turn_id,
            thread: &self.session.thread_id,
            subagent: self.session.agent.as_deref().unwrap_or_default(),
        }
    }
}
fn rewrite(
    e: &Endpoint<'_>,
    ask: &Ask<'_>,
    opts: &Options<'_>,
) -> Result<(Vec<u8>, Tools), Box<Response>> {
    let (client, stream, body, input) = (ask.protocol, ask.stream, ask.body, ask.input);
    let Endpoint {
        model, dest, rules, ..
    } = *e;
    let load = |key: &str| model.provider.signatures.as_ref()?.load(key);
    let error = |status, message| Err(Box::new(crate::failure(status, message, client)));
    let native_request = dest == client
        && (stream
            || match client {
                Protocol::Gemini => false,
                Protocol::Chat => !rules.collect_chat(),
                _ => true,
            });
    let (payload, tools) = if native_request {
        let payload = match input {
            Some(input) => input.native(&model.upstream, client),
            None => body.to_vec(),
        };
        let payload = if client == Protocol::Gemini && !opts.effort.is_empty() {
            request::gemini::with_effort(payload, &model.upstream, &opts.effort, opts.supports_high)
        } else {
            apply_effort(payload, client, &opts.effort)
        };
        let names = Names::native(client, &payload);
        (payload, crate::translate::Tools::Native(names))
    } else {
        let mut ir = match request::for_upstream(client, dest, body) {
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
        if !opts.effort.is_empty() {
            ir.effort = Some(opts.effort.clone());
        }
        if matches!(dest, Protocol::Chat | Protocol::Responses) && ir.cache_key.is_none() {
            ir.cache_key.clone_from(&opts.cache);
        }
        rules.prepare(&mut ir, dest);
        (
            request::encode_for(&ir, dest, rules),
            crate::translate::Tools::Cross(Names::from_tools(&ir.tools), ir.aliases),
        )
    };

    // Construct a fresh request. Neither gateway credentials nor auxiliary
    // headers (cookies, working directories, proxy data) belong at the vendor.
    let payload = if dest == Protocol::Chat && (native_request || rules.gemini_chat()) {
        rules.signatures(payload, load)
    } else {
        payload
    };
    let payload = rules.body(
        dest,
        payload,
        moepie_protocol::quirks::Options {
            translated: !native_request,
            pin_upstream: opts.candidate.provider.options.pin_upstream,
            ..Default::default()
        },
    );
    Ok((payload, tools))
}

fn apply_effort(payload: Vec<u8>, wire: Protocol, effort: &str) -> Vec<u8> {
    if effort.is_empty() {
        return payload;
    }
    use serde_json::value::{RawValue, to_raw_value};
    type Fields<'a> = std::collections::BTreeMap<String, &'a RawValue>;
    let Ok(mut fields) = serde_json::from_slice::<Fields<'_>>(&payload) else {
        return payload;
    };
    let level = to_raw_value(effort).expect("string");
    let nested;
    let (key, value) = match wire {
        Protocol::Chat => ("reasoning_effort", level.as_ref()),
        Protocol::Responses | Protocol::Messages => {
            let parent = if wire == Protocol::Responses {
                "reasoning"
            } else {
                "output_config"
            };
            let mut child = match fields.get(parent).map(|v| v.get()) {
                None | Some("null") => Fields::new(),
                Some(raw) => match serde_json::from_str(raw) {
                    Ok(map) => map,
                    Err(_) => return payload,
                },
            };
            child.insert("effort".into(), &level);
            nested = to_raw_value(&child).expect("raw object");
            (parent, nested.as_ref())
        }
        _ => return payload,
    };
    fields.insert(key.into(), value);
    serde_json::to_vec(&fields).unwrap_or(payload)
}
fn backend(
    g: &Gateway,
    e: &Endpoint<'_>,
    ask: &Ask<'_>,
    payload: &[u8],
    opts: &Options<'_>,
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
    let request = vendor::headers(
        (g.post)(&g.client, target),
        rules,
        headers,
        dest,
        provider.key(),
        payload,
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
    let e = endpoint(model, ask).ok_or_else(|| {
        Box::new(crate::failure(
            StatusCode::BAD_GATEWAY,
            "no configured endpoint",
            ask.protocol,
        ))
    })?;
    let (payload, tools) = rewrite(&e, ask, &opts)?;
    let payload = opts.extra(payload, ask.protocol)?;
    let provider = &model.provider;
    let dest = e.dest;
    let native =
        (ask.protocol == Protocol::Responses && dest == ask.protocol).then_some(provider.as_ref());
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
    let payload = match &recall {
        Some(tap) => tap.restore(payload, tokio::time::Instant::now()),
        None => payload,
    };
    let repairs = e.rules.repairs(dest, &payload);
    Ok(Prepared {
        backend: backend(g, &e, ask, &payload, &opts),
        body: payload.into(),
        delta: delta.map(Into::into),
        delivery: Delivery {
            provider,
            dest,
            tools,
            repairs,
            recall,
            pending,
        },
    })
}

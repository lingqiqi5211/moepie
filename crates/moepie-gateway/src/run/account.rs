//! Stage 4. Capture the authorized preview before affinity and pinning. The
//! planner also visits the held, capped and unlisted credentials here.
use super::*;
use crate::{
    codex::{
        dispatch::Attempt,
        host::{Login, Signed},
        images::Images,
        seals::{self, Requirements, Route},
        upstream,
    },
    prepare::{self, Delivery, Prepared},
    send::Backend,
    translate::Tools,
};
use axum::http::HeaderMap;
use moepie_core::providers::{Model, Provider, vertex::Vertex};
use moepie_protocol::{
    quirks::{
        Rules,
        codex::{self, Account, Reader, VendorOptions},
    },
    textcalls::Names,
};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Scope {
    allowed: Option<HashMap<(String, String), Reader>>,
    pub(super) compact: super::checkpoint::Compaction,
    pub(super) writer: Option<seals::Writer>,
    pub(super) body: Option<Vec<u8>>,
}

fn lane(c: &Candidate) -> (String, String) {
    (c.row.key.clone(), c.row.member.model.clone())
}

fn agent(c: &Candidate) -> &str {
    match &c.credential {
        Credential::Account { agent, .. } => agent,
        _ => "",
    }
}
fn adapter(p: &Provider) -> bool {
    p.chat.is_none() && p.gemini.is_none() && p.responses.is_none() && p.anthropic.is_none()
}

impl Scope {
    pub(super) fn known(&self) -> bool {
        self.writer.is_some()
    }
    pub(super) fn preview(&self, ask: &Ask<'_>) -> Option<std::cell::RefCell<Vec<Candidate>>> {
        (ask.protocol == Protocol::Responses && self.allowed.is_none()).then(Default::default)
    }
    pub(super) fn eligible(
        &self,
        c: &Candidate,
        preview: Option<&std::cell::RefCell<Vec<Candidate>>>,
    ) -> bool {
        if let Some(rows) = preview {
            rows.borrow_mut().push(c.clone());
        }
        self.allowed
            .as_ref()
            .is_none_or(|v| v.contains_key(&lane(c)))
    }
}

impl Request {
    pub(super) fn account_provider(&self, c: &Candidate) -> Option<Provider> {
        if self.relaying() {
            return Some(Provider::account(&c.provider, None));
        }
        if crate::plugins::uses(&self.frame, c, self.now()) {
            return crate::plugins::provider(&self.frame, c, self.now());
        }
        if let Some(provider) = self.claude_provider(c) {
            return Some(provider);
        }
        let host = self.g.services().accounts.as_ref()?;
        if let Some(provider) = host.provider(c) {
            return Some(provider);
        }
        (c.provider.is_vertex()
            || matches!(agent(c), "copilot" | "codex" | "gemini" | "antigravity"))
        .then(|| Provider::account(&c.provider, self.frame.signatures.clone()))
    }
    pub(super) fn antigravity_turn(&self, c: &Candidate) -> bool {
        agent(c) == "antigravity" && self.ir.instructions.iter().any(|p| {
            matches!(&p.content, ir::Content::Text(t) if moepie_protocol::quirks::antigravity::hint(t).is_some())
        })
    }
    fn route<'a>(&self, c: &'a Candidate) -> Route<'a> {
        let responses = match agent(c) {
            "codex" => true,
            "copilot" if c.provider.account_only => self.entry(c).is_none_or(|e| {
                e.model.apis.is_empty() || e.model.apis.contains(&Protocol::Responses)
            }),
            "" | "copilot" if !c.provider.is_vertex() => self.model(c).is_some_and(|m| {
                prepare::select(&m, Protocol::Responses, |_| true)
                    .is_some_and(|(d, _, _)| d == Protocol::Responses)
            }),
            _ => false,
        };
        Route {
            candidate: c,
            responses,
        }
    }
    pub(super) fn constrain(
        &self,
        ask: &Ask<'_>,
        candidates: &[Candidate],
    ) -> Result<Scope, plan::NoRoute> {
        let rows: Vec<_> = candidates.iter().map(|c| self.route(c)).collect();
        let host = self
            .g
            .services()
            .accounts
            .as_ref()
            .and_then(|a| a.evidence());
        let key = &self.row.caller_key_id;
        let mut answers = Vec::new();
        if codex::has_sealed_agent(ask.body) {
            // Match plan::filtered's group or direct member ID, including
            // local aliases. A direct client relay may be outside the directory.
            let groups = &self.frame.generation.groups;
            let scope = if let Some((group, _)) = groups.find(&self.budget_model) {
                format!("group/{}", group.id)
            } else if let Some((provider, model)) = groups.resolve(&self.budget_model) {
                format!("{provider}/{model}")
            } else {
                self.budget_model.clone()
            };
            for id in self.session.seal_keys(key, &scope) {
                if let Some(a) = self
                    .g
                    .services()
                    .affinity
                    .lead_answer(id, self.now().as_millisecond())
                {
                    answers.push(
                        a.key
                            .split(['#', '@'])
                            .next()
                            .unwrap_or_default()
                            .to_owned(),
                    );
                }
            }
            if !seals::readable(&rows, &answers)
                && let Some(h) = host
            {
                answers.extend(h.answers(key, &self.session.for_answers(scope)));
            }
        }
        let (compact, input) = self.compact_input(ask, &rows)?;
        let (requirements, body) =
            Requirements::prepare(input, &rows, &answers, |digest| host?.writer(key, digest))
                .map_err(|e| plan::NoRoute {
                    status: 400,
                    message: e.to_string(),
                    ..Default::default()
                })?;
        let allowed = rows
            .iter()
            .filter_map(|r| {
                requirements
                    .eligible(*r, &answers)
                    .ok()
                    .map(|v| (lane(r.candidate), v))
            })
            .collect();
        Ok(Scope {
            compact,
            allowed: Some(allowed),
            writer: requirements.writer,
            body: (body != ask.body).then_some(body),
        })
    }
    fn sanitized(
        &self,
        ask: &Ask<'_>,
        model: &Model,
        c: &Candidate,
    ) -> Result<Option<Vec<u8>>, Box<Response>> {
        if ask.protocol != Protocol::Responses {
            return Ok(None);
        }
        let body = self.account.body.as_deref().unwrap_or(ask.body);
        let filtered = self.plan.routing_key.and_then(|key| {
            self.g
                .services()
                .affinity
                .without_refused(key, c, body, self.now().as_millisecond())
        });
        let raw = filtered.as_deref().unwrap_or(body);
        if adapter(&model.provider) && agent(c) == "codex" {
            return Ok((raw != ask.body).then(|| raw.to_vec()));
        }
        let (dest, rules) = prepare::select(model, ask.protocol, |_| true).map_or(
            (Protocol::Gemini, Rules::new("", "", &model.upstream)),
            |(d, _, r)| (d, r),
        );
        let t = codex::Target {
            rules,
            account: match agent(c) {
                "" => Account::None,
                "copilot" => Account::Copilot,
                _ => Account::Other,
            },
        };
        let opts = VendorOptions {
            compaction: self.account.compact.whole,
            reader: self
                .account
                .allowed
                .as_ref()
                .and_then(|v| v.get(&lane(c)))
                .copied()
                .unwrap_or_default(),
            access: if c.provider.is_remote() {
                codex::Access::Remote
            } else {
                codex::Access::Ordinary
            },
            ..Default::default()
        };
        let mut payload = t.for_vendor(raw.to_vec(), opts).map_err(|_| bad(ask))?;
        if dest == Protocol::Responses {
            payload = t.ids(payload, false);
        }
        Ok((payload != ask.body).then_some(payload))
    }
    /// A signed lane asks the host again after every new admission. The
    /// host decides whether its cached login is still usable.
    async fn login(&self, c: &Candidate) -> Result<Signed, crate::codex::host::Refresh> {
        use crate::codex::host::Refresh;
        let host = self
            .g
            .services()
            .accounts
            .as_ref()
            .ok_or(Refresh::Unavailable)?;
        let mut selected;
        let c = if agent(c) == "antigravity" {
            selected = c.clone();
            selected.row.member.effort = self.requested_effort(c);
            &selected
        } else {
            c
        };
        tokio::time::timeout_at(
            self.attempt + Duration::from_secs(30),
            host.sign(&self.frame, c, self.now(), self.plan.test_off),
        )
        .await
        .unwrap_or(Err(Refresh::Timeout))
    }
    pub(super) async fn prepare_attempt<'a>(
        &self,
        model: &'a Model,
        ask: &Ask<'_>,
        c: &Candidate,
        pending: Option<Pending>,
    ) -> Result<Prepared<'a>, Box<Response>> {
        let clean = self.sanitized(ask, model, c)?;
        let replacement = clean.as_deref().or_else(|| self.text_body(c));
        let body = replacement.unwrap_or(ask.body);
        let input = replacement.and_then(moepie_protocol::chat::Request::parse);
        let local = Ask {
            body,
            input: input.as_ref().or(ask.input),
            ..*ask
        };
        if self.relaying() && !self.g.claude_probe {
            return self.relay_attempt(model, c, &local, pending);
        }
        if let Some(attempt) = self.claude_attempt(c, &model.upstream, ask.stream) {
            let lane = super::passing::Lane { c, ask: &local };
            return self.prepare_claude(model, lane, pending, attempt);
        }
        if self.g.claude_probe {
            return Err(Box::new(crate::failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "Claude Code is unavailable to run the model test",
                ask.protocol,
            )));
        }
        if !adapter(&model.provider) {
            let mut prepared =
                prepare::prepare(&self.g, model, &local, pending, self.wire_options(c))?;
            if crate::plugins::is_endpoint(&model.provider) {
                prepared.backend =
                    crate::plugins::Call::new(&self.frame, c, &self.session.id, self.now())
                        .and_then(|call| call.prepare(prepared.backend))
                        .ok_or_else(|| {
                            Box::new(crate::failure(
                                StatusCode::BAD_GATEWAY,
                                "plugin route unavailable",
                                ask.protocol,
                            ))
                        })?;
                prepared.delta = None;
            }
            return Ok(prepared);
        }
        let (dest, tools, attempt) = match self.login(c).await {
            Ok(login) => self.signed(model, &local, c, login).await?,
            Err(err) => {
                let base = match agent(c) {
                    "copilot" => moepie_protocol::vendor::COPILOT_ORIGIN,
                    "gemini" => moepie_protocol::vendor::CODE_ASSIST,
                    "antigravity" => moepie_protocol::vendor::ANTIGRAVITY,
                    _ => upstream::BASE,
                };
                let url = if c.provider.is_vertex() {
                    c.provider
                        .vertex()
                        .ok()
                        .flatten()
                        .and_then(|v| v.base().ok())
                        .and_then(|v| v.parse().ok())
                        .ok_or_else(|| bad(ask))?
                } else {
                    base.parse().unwrap()
                };
                (
                    ask.protocol,
                    Tools::Native(Names::native(ask.protocol, body)),
                    Attempt::Refresh(url, err),
                )
            }
        };
        let rules = Rules::new(
            attempt.url().host_str().unwrap_or_default(),
            "",
            &model.upstream,
        );
        let repairs = rules.repairs(dest, attempt.bytes());
        let mut encoding =
            prepare::Encoding::account(&self.g, c, dest, &model.upstream, attempt.url());
        encoding.translated = matches!(tools, Tools::Cross(..));
        Ok(Prepared {
            encoding,
            body: axum::body::Bytes::copy_from_slice(attempt.bytes()),
            backend: Backend::Account(attempt),
            delta: None,
            delivery: Delivery {
                provider: &model.provider,
                dest,
                tools,
                repairs,
                zen_free: None,
                recall: None,
                pending,
            },
        })
    }
    fn account_input(
        &self,
        c: &Candidate,
        ask: &Ask<'_>,
        dest: Protocol,
        body: &[u8],
    ) -> Option<crate::retry::RouteRequest> {
        use crate::{
            prepare::route,
            retry::{self, Fact},
        };
        let opts = self.wire_options(c);
        let mut request = opts.translated_input(ask.protocol, dest, body).ok()?;
        moepie_protocol::gemini::restore(&mut request, |k| self.frame.signatures.as_ref()?.load(k));
        let mut ir = retry::RouteRequest(request);
        if self
            .g
            .listener
            .retry
            .lock()
            .unwrap()
            .known(route(c, dest), self.now().as_millisecond())
            .contains(&Fact::Forced)
        {
            retry::unforce(&mut ir);
        }
        Some(ir)
    }
    pub(super) fn retry_input(
        &self,
        lane: &passing::Lane<'_>,
        dest: Protocol,
    ) -> Option<crate::retry::RouteRequest> {
        let passing::Lane { c, ask } = *lane;
        let model = self.model(c)?;
        let clean = self.sanitized(ask, &model, c).ok()?;
        let body = clean
            .as_deref()
            .or_else(|| self.text_body(c))
            .unwrap_or(ask.body);
        self.account_input(c, ask, dest, body)
    }
    pub(super) async fn renew(
        &self,
        c: &Candidate,
        backend: &mut Backend,
        body: &[u8],
    ) -> Option<()> {
        let Backend::Account(attempt) = backend else {
            return Some(());
        };
        if self.relaying() {
            return Some(());
        }
        match self.login(c).await {
            Ok(login) => attempt.renew(c, login, body).ok()?,
            Err(err) => *attempt = Attempt::Refresh(attempt.url().clone(), err),
        }
        Some(())
    }
    pub(super) async fn rebuild(
        &self,
        lane: &passing::Lane<'_>,
        p: &mut Prepared<'_>,
        ir: crate::retry::RouteRequest,
    ) -> Option<()> {
        let passing::Lane { c, ask } = *lane;
        let model = self.model(c)?;
        let turn = Turn {
            c,
            ask,
            name: &model.upstream,
            dest: p.delivery.dest,
            entry: &self.g.backend,
            images: &self.g.listener.codex_images,
            opts: self.wire_options(c),
            tier: self.tier(c),
        };
        let attempt = match self.login(c).await {
            Ok(login) => turn.sign(login, ir.0).await.ok()?,
            Err(err) => Attempt::Refresh(p.backend.url(), err),
        };
        p.body = axum::body::Bytes::copy_from_slice(attempt.bytes());
        p.backend = Backend::Account(attempt);
        Some(())
    }
    async fn signed(
        &self,
        m: &Model,
        ask: &Ask<'_>,
        c: &Candidate,
        login: Signed,
    ) -> Result<(Protocol, Tools, Attempt), Box<Response>> {
        if let Login::Copilot(turn) = login.login {
            return self.copilot(ask, c, turn);
        }
        let opts = self.wire_options(c);
        let name = &m.upstream;
        let dest = if c.provider.is_vertex() {
            Vertex::protocol(name)
        } else if agent(c) == "codex" {
            Protocol::Responses
        } else {
            Protocol::Gemini
        };
        let turn = Turn {
            c,
            ask,
            name,
            dest,
            opts,
            entry: &self.g.backend,
            images: &self.g.listener.codex_images,
            tier: self.tier(c),
        };
        if c.provider.is_vertex() && ask.protocol == dest {
            let Login::Vertex { token } = login.login else {
                return Err(bad(ask));
            };
            let payload = prepare::native(ask, name, &turn.opts);
            let load = |key: &str| self.frame.signatures.as_ref()?.load(key);
            let payload = match dest {
                Protocol::Gemini => crate::vertex::native_gemini(payload, load),
                Protocol::Chat => moepie_protocol::signature::strip_chat(payload, load),
                _ => payload,
            };
            let tools = Tools::Native(Names::native(dest, &payload));
            return Ok((dest, tools, turn.vertex(&token, payload, ask.stream)?));
        }
        let native = ask.protocol == dest && dest == Protocol::Responses;
        let mut request = if native {
            ir::Request::default()
        } else {
            self.account_input(c, ask, dest, ask.body)
                .ok_or_else(|| bad(ask))?
                .0
        };
        let tools = if native {
            Tools::Native(Names::native(dest, ask.body))
        } else {
            Tools::Cross(
                Names::from_tools(&request.tools),
                std::mem::take(&mut request.aliases),
            )
        };
        let attempt = turn.sign(login, request).await?;
        Ok((dest, tools, attempt))
    }

    fn copilot(
        &self,
        ask: &Ask<'_>,
        c: &Candidate,
        turn: crate::copilot::Turn,
    ) -> Result<(Protocol, Tools, Attempt), Box<Response>> {
        let opts = self.wire_options(c);
        let model = &turn.model;
        let preferred = if moepie_protocol::claude_model(model) {
            Protocol::Messages
        } else if opts.preferred_api == Some(Protocol::Responses) {
            Protocol::Responses
        } else {
            ask.protocol
        };
        let dest = [
            preferred,
            Protocol::Chat,
            Protocol::Responses,
            Protocol::Messages,
        ]
        .into_iter()
        .find(|wire| turn.apis.contains(wire))
        .ok_or_else(|| bad(ask))?;
        let (payload, tools) = if ask.protocol == dest && (dest != Protocol::Chat || ask.stream) {
            let payload = prepare::native(ask, model, &opts);
            let names = Names::native(dest, &payload);
            (payload, Tools::Native(names))
        } else {
            let mut ir = self
                .account_input(c, ask, dest, ask.body)
                .ok_or_else(|| bad(ask))?
                .0;
            let payload = moepie_protocol::request::upstream(&ir, dest, model);
            let tools = Tools::Cross(
                Names::from_tools(&ir.tools),
                std::mem::take(&mut ir.aliases),
            );
            (payload, tools)
        };
        Ok((
            dest,
            tools,
            copilot_attempt(ask, &opts, turn, dest, payload)?,
        ))
    }
}

fn copilot_attempt(
    ask: &Ask<'_>,
    opts: &prepare::Options<'_>,
    turn: crate::copilot::Turn,
    dest: Protocol,
    payload: Vec<u8>,
) -> Result<Attempt, Box<Response>> {
    let payload = opts.extra(payload, ask.protocol)?;
    let payload = moepie_protocol::quirks::copilot::tools(dest, &turn.model, payload);
    let request = turn.request(dest, payload).map_err(|_| bad(ask))?;
    Ok(Attempt::Copilot(request, Box::new(turn), dest))
}

struct Turn<'a> {
    c: &'a Candidate,
    ask: &'a Ask<'a>,
    name: &'a str,
    dest: Protocol,
    entry: &'a crate::codex::backend::Entry,
    images: &'a std::sync::Arc<Images>,
    opts: prepare::Options<'a>,
    tier: super::tier::Intent,
}
impl Turn<'_> {
    fn openai(&self, token: &str, data: Vec<u8>) -> Result<Attempt, Box<Response>> {
        let ask = self.ask;
        let mut h = HeaderMap::new();
        h.insert(
            "authorization",
            upstream::bearer(token).map_err(|_| bad(ask))?,
        );
        h.insert("content-type", "application/json".parse().unwrap());
        if !upstream::api_key(&h) {
            return Err(bad(ask));
        }
        let relay = upstream::Relay {
            method: axum::http::Method::POST,
            rest: self.entry.path().0,
            query: self.entry.path().1,
            headers: &h,
        };
        let t = codex::Target {
            rules: Rules::new(moepie_protocol::vendor::OPENAI_API, "", self.name),
            account: Account::None,
        };
        let data = t
            .for_vendor(data, VendorOptions::default())
            .map_err(|_| bad(ask))?;
        let data = self.opts.extra(data, ask.protocol)?;
        let p = upstream::relay(relay, t.ids(data, false), None).map_err(|_| bad(ask))?;
        Ok(Attempt::Http(p.request))
    }
    fn vertex(&self, token: &str, body: Vec<u8>, stream: bool) -> Result<Attempt, Box<Response>> {
        let input = crate::vertex::Input {
            model: self.name,
            path: "/v1/messages",
            stream,
            ids: self.opts.conversation(),
        };
        crate::vertex::prepare_turn(self.c, token, input, body, self.ask.headers)
            .map(|(_, request)| Attempt::Http(request))
            .map_err(|_| bad(self.ask))
    }
    async fn chatgpt(
        &self,
        creds: &upstream::Login<'_>,
        mut body: Vec<u8>,
        prompt: &str,
        checkout: Option<Box<crate::codex::host::Checkout>>,
    ) -> Result<Attempt, Box<Response>> {
        let ultra = checkout.as_ref().map(|c| c.ultra).unwrap_or_default();
        if let Some(value) = self.tier.wire(ultra) {
            body = super::tier::set(&body, value).ok_or_else(|| bad(self.ask))?;
        }
        let body = self.images.fit(body.into()).await.into();
        let p = if self.entry.compact() {
            self.entry.resign(self.ask.headers, body, (self.c, creds))
        } else {
            upstream::account(self.c, creds, self.ask.headers, body, prompt)
        }
        .map_err(|_| bad(self.ask))?;
        Ok(Attempt::Codex(p, self.c.row.key.clone(), checkout))
    }
    async fn sign(&self, login: Signed, request: ir::Request) -> Result<Attempt, Box<Response>> {
        let (ask, name, c, dest, opts) = (self.ask, self.name, self.c, self.dest, &self.opts);
        let encode = || {
            if ask.protocol == dest && dest == Protocol::Responses {
                prepare::apply_effort(
                    ask.input.expect("Responses input").native(name, dest),
                    dest,
                    opts,
                )
            } else {
                moepie_protocol::request::upstream(&request, dest, name)
            }
        };
        let signed = match login.login {
            Login::Copilot(turn) if agent(c) == "copilot" && turn.apis.contains(&dest) => {
                let payload = moepie_protocol::request::upstream(&request, dest, &turn.model);
                copilot_attempt(ask, opts, turn, dest, payload)?
            }
            Login::ChatGpt {
                id,
                token,
                account,
                version,
                platform,
                prompt,
            } => {
                let creds = upstream::Login {
                    id: &id,
                    token: &token,
                    account: &account,
                    version: &version,
                    platform: &platform,
                };
                let body = opts.extra(encode(), ask.protocol)?;
                self.chatgpt(&creds, body, &prompt, login.codex).await?
            }
            Login::OpenAi { id, token } if upstream::agent(c, &id) == Ok("codex") => {
                self.openai(&token, encode())?
            }
            Login::Google {
                id,
                token,
                project,
                user_agent,
                unified,
                variant,
                wire,
                tier,
                prompt_as_written,
                proxy,
                loopback,
            } => {
                use crate::code_assist::{self, Login, Variant};
                let login = Login {
                    id: &id,
                    token: &token,
                    project: &project,
                    user_agent: &user_agent,
                    unified,
                };
                let nonce = crate::translate::identity().0;
                let v = Variant {
                    sent: if variant.is_empty() { name } else { &variant },
                    wire: if wire.is_empty() { name } else { &wire },
                    tier: tier.as_deref(),
                    prompt_as_written,
                    nonce: &nonce,
                };
                Attempt::Google {
                    request: code_assist::prepare(c, &login, &v, request).map_err(|_| bad(ask))?,
                    proxy,
                    loopback,
                    project,
                    unified,
                    wire: v.wire.to_owned(),
                }
            }
            Login::Vertex { token } if c.provider.is_vertex() => {
                let data = if dest == Protocol::Gemini {
                    crate::vertex::gemini(request, name, &c.row.member.levels)
                } else {
                    encode()
                };
                self.vertex(&token, data, true)?
            }
            _ => return Err(bad(ask)),
        };
        Ok(signed)
    }
}
fn bad(ask: &Ask<'_>) -> Box<Response> {
    Box::new(crate::failure(
        StatusCode::BAD_GATEWAY,
        "cannot prepare account request",
        ask.protocol,
    ))
}

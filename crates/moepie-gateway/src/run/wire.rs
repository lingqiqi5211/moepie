use super::*;
use crate::{
    prepare::{self, Prepared},
    send::Dispatch,
};
use moepie_core::{
    providers::{Model, Provider},
    routes::admission::Limits,
};

pub(super) struct HoldTarget<'a> {
    pub ask: &'a Ask<'a>,
    pub last: bool,
    pub translated: bool,
}

pub(super) fn proxy(c: &Candidate) -> Option<&str> {
    match &c.credential {
        Credential::Key(k) => c.provider.proxy_for(k),
        _ => c.provider.proxy.as_deref(),
    }
}
pub(super) fn configure(request: &Request, c: &Candidate) -> bool {
    let g = &request.g;
    let p = &c.provider;
    let account = match &c.credential {
        Credential::Key(k) => k.max_concurrency.map(|v| v as i32),
        _ => None,
    };
    let Ok(limits) = Limits::checked(
        moepie_core::routes::admission::Concurrency {
            provider: plan::setting(p, "maxConcurrency"),
            plugin: crate::plugins::route(&request.frame, c)
                .map_or(0, |r| r.max_concurrency as i32),
            account,
        },
        plan::setting(p, "queueLimit"),
        plan::setting(p, "queueWait"),
        plan::setting(p, "maxRPM"),
    ) else {
        return false;
    };
    g.admission().configure(&c.row.key, limits);
    true
}
impl Request {
    pub(super) fn upstream_name<'a>(&'a self, c: &'a Candidate) -> &'a str {
        self.entry(c)
            .map(|e| e.upstream.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&c.row.member.model)
    }
    pub(super) fn model(&self, c: &Candidate) -> Option<Model> {
        let p = &c.provider;
        let mut provider = if matches!(&c.credential, Credential::Account { .. }) || p.is_vertex() {
            self.account_provider(c)?
        } else {
            let key = match &c.credential {
                Credential::Key(k) => Some(k),
                _ => None,
            };
            Provider::selected(p, key, self.frame.signatures.clone())?
        };
        provider.hide_identity = self.g.identity.as_ref().is_some_and(|who| who.restricted());
        let upstream = if self
            .frame
            .plugins
            .as_ref()
            .is_some_and(|p| p.owns(&c.provider.id))
        {
            crate::plugins::route(&self.frame, c)?
                .model
                .native_id()
                .to_owned()
        } else {
            self.upstream_name(c).to_owned()
        };
        Some(Model {
            id: format!("{}/{}", p.id, c.row.member.model),
            provider: Arc::new(provider),
            upstream,
        })
    }
    pub(super) fn outward<'a>(&self, model: &'a Model, ask: &'a Ask<'_>) -> Option<&'a str> {
        if model.provider.hide_identity {
            return Some(ask.model);
        }
        let requested = ask
            .headers
            .get("x-magpie-response-model")
            .and_then(|h| h.to_str().ok())
            .unwrap_or_default()
            .trim();
        if requested.eq_ignore_ascii_case("vendor") {
            return None;
        }
        if requested.eq_ignore_ascii_case("member")
            || self.frame.generation.settings.member_model
                && !matches!(self.agent.as_str(), "claude" | "claude-desktop" | "codex")
        {
            return Some(&model.id);
        }
        (ask.model != model.upstream).then_some(ask.model)
    }
    pub(super) fn member_headers(model: &Model, headers: &mut axum::http::HeaderMap) {
        if !model.provider.hide_identity
            && let (Ok(provider), Ok(id)) = (model.provider.id.parse(), model.id.parse())
        {
            headers.insert("x-magpie-provider", provider);
            headers.insert("x-magpie-model", id);
        }
    }
    fn override_effort<'a>(&'a self, c: &'a Candidate) -> (&'a str, bool) {
        let m = &c.row.member;
        let levels = self
            .entry(c)
            .map_or(m.levels.as_slice(), |e| e.model.efforts.as_slice());
        let auto = self
            .plan
            .rules
            .iter()
            .find(|r| {
                !r.decision.effort.is_empty()
                    && r.path.len() <= m.via.len() + 1
                    && r.path.iter().skip(1).zip(&m.via).all(|(a, b)| a == &b.id)
            })
            .map_or("", |r| r.decision.effort.as_str());
        use moepie_core::catalog::nearest_effort;
        let group = self
            .frame
            .generation
            .groups
            .find(&self.plan.scope)
            .map(|(g, _)| g);
        let offered = std::iter::once(m.levels.as_slice())
            .chain(group.into_iter().map(|g| g.levels.as_slice()))
            .chain(m.via.iter().map(|g| g.levels.as_slice()))
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        // A model suffix is fixed just like a member setting. The automatic
        // turn pick only adjusts reasoning that the caller already enabled.
        let suffix = nearest_effort(&self.plan.asked_effort, offered);
        let fixed = [m.effort.as_str(), self.plan.rule_effort(c, levels), suffix]
            .into_iter()
            .find(|s| !s.is_empty());
        let original = self.ir.effort.as_deref().unwrap_or_default();
        if fixed.is_none() && self.ir.thinking != Some(true) {
            return ("", false);
        }
        let picked = if auto.is_empty() { original } else { auto };
        let want = fixed.unwrap_or_else(|| nearest_effort(picked, offered));
        let fitted = nearest_effort(if want == "ultra" { "max" } else { want }, levels);
        if fixed.is_none() && fitted == original {
            return ("", false);
        }
        let level =
            if levels.is_empty() && fitted == "xhigh" && (fixed.is_some() || !auto.is_empty()) {
                "high"
            } else {
                fitted
            };
        (level, fixed.is_some())
    }
    pub(super) fn effort(&self, c: &Candidate) -> String {
        // Once a candidate is prepared, its wire level wins over the IR's
        // normalized value. Before preparation the explicit off switch is
        // authoritative for account selection.
        if self.current.as_ref().is_some_and(|current| {
            current.row.key == c.row.key && current.row.member.model == c.row.member.model
        }) {
            return self.row.effort.clone();
        }
        self.requested_effort(c)
    }
    fn requested_effort(&self, c: &Candidate) -> String {
        let (level, _) = self.override_effort(c);
        if level.is_empty() && self.ir.thinking == Some(false) {
            return "none".into();
        }
        if level.is_empty() {
            return self.ir.effort.clone().unwrap_or_default();
        }
        level.to_owned()
    }
    pub(super) fn text_lane(&self, c: &Candidate) -> bool {
        self.entry(c)
            .is_some_and(|e| e.model.image_input == Some(false))
    }
    pub(super) fn text_body(&self, c: &Candidate) -> Option<&[u8]> {
        match &self.text_only {
            moepie_protocol::request::TextOnly::Omitted(body) if self.text_lane(c) => Some(body),
            _ => None,
        }
    }
    pub(super) fn sent_effort(&self, c: &Candidate, ask: &Ask<'_>, p: &Prepared<'_>) -> String {
        let Some(sent) = p.wire_level(&p.body) else {
            return self.requested_effort(c);
        };
        // Keep the established normalized label for a native client alias
        // (e.g. minimal → low), but never normalize a new retry level this way.
        if !sent.is_empty()
            && matches!(ask.protocol, Protocol::Chat | Protocol::Responses)
            && ask.protocol == p.delivery.dest
            && !p.encoding.translated
            && let Some(original) = &self.ir.effort
            && sent != *original
            && self.ir.thinking == Some(true)
            && p.wire_level(ask.body).as_ref() == Some(&sent)
        {
            return original.clone();
        }
        sent
    }
    pub(super) fn wire_options<'a>(&'a self, c: &'a Candidate) -> prepare::Options<'a> {
        let (effort, fixed) = self.override_effort(c);
        prepare::Options {
            preferred_api: self.entry(c).and_then(|e| e.preferred_api),
            output: self.entry(c).map_or(0, |e| e.model.output.into()),
            candidate: c,
            session: &self.session,
            // The protocol already handles the original request, including
            // inferred effort from native thinking budgets.
            effort,
            fixed,
            levels: self
                .entry(c)
                .map_or(&c.row.member.levels[..], |e| &e.model.efforts),
            supports_high: self.entry(c).is_some_and(|e| {
                e.model
                    .efforts
                    .iter()
                    .any(|s| matches!(s.as_str(), "xhigh" | "max"))
            }),
            cache: self.session.prompt_cache_key(c, &self.ir),
            zen: crate::zen_free::facts(self.entry(c), &self.frame.generation.settings),
        }
    }
    pub(super) async fn count(mut self, ask: Ask<'_>) -> Response {
        use crate::messages::{self, Count};
        let mut order = Order::new(&self);
        // An account fallback may use another tokenizer. Keep mixed plans
        // on the requested provider/model, even if it can only estimate.
        let pinned = self.frame.plugins.as_ref().and_then(|directory| {
            let first = self.plan.order.first()?;
            self.plan
                .order
                .iter()
                .any(|c| directory.owns(&c.provider.id))
                .then(|| {
                    self.frame
                        .generation
                        .groups
                        .resolve(&self.budget_model)
                        .unwrap_or_else(|| {
                            (first.provider.id.clone(), first.row.member.model.clone())
                        })
                })
        });
        let mut last = None;
        while let Some(c) = order.next(&mut self) {
            if pinned
                .as_ref()
                .is_some_and(|(p, m)| *p != c.provider.id || *m != c.row.member.model)
            {
                continue;
            }
            let Some(model) = self.model(&c) else {
                continue;
            };
            if model.provider.anthropic.is_none() {
                continue;
            }
            let plugin = if self
                .frame
                .plugins
                .as_ref()
                .is_some_and(|p| p.owns(&c.provider.id))
            {
                let Some(call) = crate::plugins::Call::count(&self.frame, &c, &self.session.id)
                else {
                    continue;
                };
                Some(call)
            } else {
                None
            };
            if self.g.full_trail(&c) {
                return self.counted(peer::looped(ask.protocol));
            }
            if let Err(reply) = self.admit(&c, &ask, &mut order).await {
                last.get_or_insert(reply);
                continue;
            }
            let text = self
                .text_body(&c)
                .and_then(moepie_protocol::chat::Request::parse);
            let local = Ask {
                input: text.as_ref().or(ask.input),
                ..ask
            };
            let result = messages::count_on(
                (&self.g, plugin),
                &local,
                &model,
                &self.dispatch(&c, None),
                self.wire_options(&c),
            )
            .await;
            self.release();
            match result {
                Count::Done(reply) => return self.counted(reply),
                Count::Retry(reply) => last = Some(reply),
            }
        }
        self.counted(last.unwrap_or_else(|| messages::estimate(ask.input.expect("messages count"))))
    }
    pub(super) fn dispatch<'a>(
        &'a self,
        c: &'a Candidate,
        first: Option<Duration>,
    ) -> Dispatch<'a> {
        let limit = Duration::from_secs(600);
        Dispatch {
            peer: c.provider.is_remote().then_some(peer::Peer {
                candidate: c,
                gateway: &self.g,
                session: &self.session,
                agent: &self.agent,
            }),
            health: &self.g.listener.health,
            network: self.frame.network.as_deref(),
            proxy: proxy(c),
            tls: match c.credential {
                Credential::Account { .. } => Default::default(),
                _ => c.provider.tls_policy(),
            },
            deadline: self.attempt + first.unwrap_or(limit).min(limit),
            permit: self
                .permit
                .as_ref()
                .map(|p| (p, c.provider.id.as_str(), c.row.key.as_str())),
        }
    }
    pub(super) fn rules(
        &self,
        c: &Candidate,
        dest: Protocol,
        vendor: Vendor,
        target: HoldTarget<'_>,
    ) -> hold::HoldRules {
        let HoldTarget {
            ask,
            last,
            translated,
        } = target;
        let mut r = hold::HoldRules::new(dest, self.attempt);
        r.model = c.row.member.model.clone();
        r.codec = true;
        r.vendor = vendor;
        r.streaming = ask.stream;
        r.last = last;
        r.relay_json = last && !translated && dest == Protocol::Chat && ask.protocol == dest;
        let own = c.provider.options.first_token_seconds;
        let seconds = if own > 0 {
            own as u64
        } else {
            c.policy.first_token.max(0) as u64
        };
        r.first_wait =
            (r.streaming && !r.last && seconds > 0).then(|| Duration::from_secs(seconds));
        r.loop_guard = !self.frame.generation.settings.no_loop_guard;
        r
    }
    pub(super) async fn admit(
        &mut self,
        c: &Candidate,
        ask: &Ask<'_>,
        order: &mut Order,
    ) -> Result<(), Response> {
        let denied = |delay: Option<u64>| {
            let mut r = crate::failure(
                if delay.is_some() {
                    StatusCode::TOO_MANY_REQUESTS
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                },
                "route unavailable",
                ask.protocol,
            );
            if let Some(n) = delay {
                r.headers_mut().insert(RETRY_AFTER, n.into());
            }
            r
        };
        if !configure(self, c) {
            return Err(denied(None));
        }
        let lease = if let Some(b) = &self.g.services().billing
            && !self.relaying()
            && ask.purpose != Purpose::Count
        {
            let name = format!("{}/{}", c.provider.id, c.row.member.model);
            Some(
                b.take(
                    self,
                    Some(c.provider.id.clone()),
                    name,
                    ask.body.len() as i64,
                )
                .await
                .map_err(|limit| {
                    if b.closing() {
                        super::planning::shutting_down(ask)
                    } else {
                        denied(limit.map(|(delay, _)| delay))
                    }
                })?,
            )
        } else {
            None
        };
        let p = order
            .comments
            .wait(
                ask.protocol,
                self.started,
                false,
                self.g.admission().acquire(&c.provider.id, &c.row.key),
            )
            .await
            .map_err(|e| {
                order.congested(&c.provider.id);
                denied(Some(e.retry_after()))
            })?;
        self.provider = lease;
        self.permit = Some(p);
        self.attempt = Instant::now();
        Ok(())
    }
}

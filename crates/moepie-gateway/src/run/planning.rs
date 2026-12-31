use super::*;
use crate::{
    classify,
    live::ReadingScope,
    plan::{Classification, NoRoute, PlanError, Query, RuleNeed, View},
};
use moepie_core::routes::{Mode, Planning, TimeZone, groups::RuleRequest};
use moepie_protocol::request::TextOnly;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

mod key_allowances;

pub(super) fn shutting_down(ask: &Ask<'_>) -> Response {
    crate::failure(
        StatusCode::SERVICE_UNAVAILABLE,
        "gateway shutting down",
        ask.protocol,
    )
}

fn unavailable() -> NoRoute {
    NoRoute {
        status: 503,
        message: "routing information unavailable".into(),
        ..Default::default()
    }
}
impl Request {
    async fn readings(&mut self, models: &HashMap<String, HashSet<String>>) -> Result<(), NoRoute> {
        let services = self.g.services();
        let providers = models.keys().cloned().collect();
        let scope = ReadingScope::for_route(&providers, self.g.identity.as_deref());
        self.readings = self
            .frame
            .route_readings(services.accounts.as_deref(), self.now(), scope)
            .await
            .ok_or_else(unavailable)?;
        if let Some(b) = &services.billing {
            self.readings.budgets.extend(
                b.read(
                    self.frame.generation.clone(),
                    self.readings.accounts.keys().cloned().collect(),
                    self.now(),
                )
                .await
                .ok_or_else(unavailable)?,
            );
        }
        self.key_allowances(models);
        Ok(())
    }
    pub(super) fn no_route(&self, e: NoRoute, protocol: Protocol) -> Response {
        let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
        let message = if !e.scoped_pin
            && self.g.identity.as_ref().is_some_and(|id| id.restricted())
            && matches!(e.status, 403 | 429 | 503)
        {
            "no permitted route available".into()
        } else {
            e.message
        };
        let mut reply = crate::failure(status, &message, protocol);
        if let Some(delay) = e.retry_after {
            reply.headers_mut().insert(RETRY_AFTER, delay.into());
        }
        reply
    }
    pub(super) async fn select(&mut self, ask: &Ask<'_>) -> Result<(), Response> {
        if self.relaying() {
            return self.select_relay(ask).await;
        }
        let query = Query {
            request: Some(&self.ir),
            ..Query::from(ask)
        };
        let generation = &self.frame.generation;
        let resolved = plan::resolve(generation, &self.frame.directory, &query)
            .map_err(|e| self.no_route(e, ask.protocol))?;
        let compact = resolved.root.is_some_and(|(g, ms)| {
            let enabled =
                |group: &moepie_core::routes::groups::Group| group.live().iter().any(|r| r.compact);
            (enabled(g) || ms.iter().any(|m| m.via.iter().any(|sub| enabled(sub))))
                && super::compact::matches(ask.headers, &self.ir)
        });
        // The Claude probe accepts direct Claude routes only. Compact requests
        // may still name a group, but cannot use direct-model fallbacks.
        let models = if self.g.claude_probe {
            HashMap::new()
        } else {
            resolved.reading_models(
                generation,
                self.g.identity.as_deref(),
                self.g.backend.compact(),
            )
        };
        self.budget_model = resolved.target;
        self.reserve_key(ask).await?;
        self.readings(&models)
            .await
            .map_err(|e| self.no_route(e, ask.protocol))?;
        self.choose(ask, compact)
            .await
            .map_err(|e| self.no_route(e, ask.protocol))
    }
    pub(super) async fn reserve_key(&mut self, ask: &Ask<'_>) -> Result<(), Response> {
        if ask.purpose == Purpose::Count {
            return Ok(());
        }
        let limit = if let Some(b) = &self.g.services().billing {
            // Count the request during the wait. On cancellation or shutdown
            // this lease owns the final row until the reservation replaces it.
            if self.key.is_none() && self.g.identity.as_ref().is_some_and(|who| who.limited()) {
                self.key = b.unreserved();
            }
            match b
                .take(self, None, self.budget_model.clone(), ask.body.len() as i64)
                .await
            {
                Ok(ticket) => {
                    self.key = Some(ticket);
                    return Ok(());
                }
                Err(_) if b.closing() => return Err(shutting_down(ask)),
                Err(limit) => limit,
            }
        } else if self.g.identity.as_ref().is_some_and(|who| who.limited()) {
            None
        } else {
            return Ok(());
        };
        Err(self.key_refusal(limit, ask.protocol))
    }
    fn key_refusal(&mut self, limit: billing::Denial, client: Protocol) -> Response {
        let (status, message, kind) = if limit.is_some() {
            (
                StatusCode::TOO_MANY_REQUESTS,
                "gateway key limit reached",
                "gateway_key_limit",
            )
        } else {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "gateway key limit unavailable",
                "gateway_key_limit_off",
            )
        };
        self.row.rejected = true;
        self.row.err_type = kind.into();
        self.row.error = message.into();
        let mut reply = crate::failure(status, message, client);
        let headers = reply.headers_mut();
        headers.insert(
            "x-should-retry",
            axum::http::HeaderValue::from_static("false"),
        );
        if let Some((delay, reset)) = limit {
            headers.insert(RETRY_AFTER, delay.into());
            headers.insert(
                "x-magpie-limit-reset",
                reset.to_string().parse().expect("RFC3339"),
            );
        }
        reply
    }
    fn route_eligible(&self, ask: &Ask<'_>, c: &Candidate) -> bool {
        (!self.g.claude_probe || self.claude_host(c).is_some())
            && (!matches!(self.text_only, TextOnly::Current) || !self.text_lane(c))
            && self
                .g
                .services()
                .accounts
                .as_ref()
                .is_none_or(|accounts| accounts.eligible(ask.body, c))
    }

    async fn choose(&mut self, ask: &Ask<'_>, compact: bool) -> Result<(), NoRoute> {
        let generation = self.frame.generation.clone();
        let defaults = generation.settings.group_defaults();
        let zone = TimeZone::system();
        let mut budget = classify::Budget::new(generation.settings.classify_wait());
        let mut mode = Mode::Peek;
        let mut turns = Default::default();
        let mut recovery = None;
        let mut recoverable = HashSet::new();
        let mut recovered = false;
        let images = !matches!(self.text_only, TextOnly::Original);
        loop {
            let preview = self.account.preview(ask);
            let result = self.g.services().with(|rests, _| {
                let view = View {
                    directory: &self.frame.directory,
                    zone: &zone,
                    readings: &self.readings,
                    identity: self.g.identity.as_deref(),
                    session: Some((&self.session, &self.g.services().affinity)),
                    facts: RuleRequest {
                        agent: self.agent.clone(),
                        compact,
                        images,
                        ..Default::default()
                    },
                    turns: std::mem::take(&mut turns),
                    planning: Planning {
                        now: self.now(),
                        rests,
                        prices: Some(&*generation.prices),
                        defaults: &defaults,
                        mode,
                    },
                };
                let result = self.plan_query(
                    ask,
                    &view,
                    preview.as_ref(),
                    recovery.as_ref().map(|_| &recoverable),
                );
                turns = view.turns;
                result
            });
            if let Some(preview) = preview
                && !preview.borrow().is_empty()
            {
                self.account = self.constrain(ask, &preview.into_inner())?;
                continue;
            }
            match result {
                Ok(p) if recovery.is_some() => {
                    let original = recovery.take().unwrap();
                    recovered = self.recover_week(p, &mut recoverable).await;
                    if !recovered {
                        return Err(original);
                    }
                    mode = Mode::Peek;
                }
                Ok(ref p) if !p.test_off && mode == Mode::Peek && ask.purpose != Purpose::Count => {
                    mode = Mode::Advance
                }
                Ok(p) => {
                    self.accept_plan(p, ask, mode);
                    return Ok(());
                }
                Err(PlanError::Refused(e)) => {
                    if let Some(original) = recovery.take() {
                        return Err(original);
                    }
                    if recovered
                        || mode != Mode::Peek
                        || ask.purpose != Purpose::Generate
                        || !Query::from(ask).pin.trim().is_empty()
                    {
                        return Err(e);
                    }
                    recoverable = self.week_lanes(&e);
                    if recoverable.is_empty() {
                        return Err(e);
                    }
                    recovery = Some(e);
                }
                Err(PlanError::Need(n)) => {
                    let answer = if ask.purpose == Purpose::Generate && !self.session.turn.within {
                        self.classify(&n, &mut budget).await
                    } else {
                        Classification::default()
                    };
                    turns.insert(n.path, answer);
                }
            }
        }
    }
    fn plan_query(
        &self,
        ask: &Ask<'_>,
        view: &View<'_>,
        preview: Option<&RefCell<Vec<Candidate>>>,
        recovery: Option<&HashSet<String>>,
    ) -> Result<plan::Plan, PlanError> {
        let query = Query {
            request: Some(&self.ir),
            ..Query::from(ask)
        };
        plan::filtered(
            &self.frame.generation,
            &mut self.g.listener.scheduler.lock().unwrap(),
            view,
            &query,
            plan::Filter {
                writer: self.account.writer.as_ref(),
                legacy_compact: self.g.backend.compact(),
                direct_only: self.g.claude_probe,
                recover_credits: recovery,
                eligible: &|c| self.route_eligible(ask, c) && self.account.eligible(c, preview),
            },
        )
    }

    fn week_lanes(&self, refused: &NoRoute) -> HashSet<String> {
        refused
            .left
            .iter()
            .filter(|lane| {
                lane.detail == "credits" && self.readings.codex_week_resets.contains(&lane.key)
            })
            .map(|lane| lane.key.clone())
            .collect()
    }

    async fn recover_week(&mut self, plan: plan::Plan, lanes: &mut HashSet<String>) -> bool {
        if plan.test_off {
            return false;
        }
        for candidate in plan
            .order
            .into_iter()
            .filter(|c| lanes.remove(&c.row.key))
            .take(4)
        {
            if self.codex_week_reset(&candidate).await {
                return true;
            }
        }
        false
    }

    fn accept_plan(&mut self, mut picked: plan::Plan, ask: &Ask<'_>, mode: Mode) {
        if mode == Mode::Peek {
            picked.routing_key = None;
        }
        if self.account.known()
            || ask.protocol == Protocol::Responses
                && self
                    .g
                    .services()
                    .accounts
                    .as_ref()
                    .is_some_and(|a| a.checkpoint(ask.body))
        {
            picked.unlisted.clear();
        }
        self.plan = picked;
        self.routed();
    }

    async fn classify(&self, n: &RuleNeed, budget: &mut classify::Budget) -> Classification {
        let (text, mut before) = classify::context(&self.ir, crate::session::user_words);
        if let Some((intent, effort, _)) = self
            .g
            .services()
            .affinity
            .previous_rule(n.key, self.now().as_millisecond())
        {
            before.intent = intent;
            before.effort = effort;
        }
        let mut q = classify::Question::for_group(
            &n.group,
            &n.facts,
            before,
            text,
            self.ir.thinking == Some(false),
        );
        q.scope = format!(
            "{}:{}",
            self.frame.generation.serial,
            self.g.identity.as_ref().map_or("", |i| &i.key_id)
        );
        let inquiry = classify::Inquiry {
            agent: &self.agent,
            group: &n.group.id,
            question: &q,
        };
        let d = self
            .g
            .listener
            .classifier
            .classify(inquiry, budget, || async {
                let mut intent = String::new();
                let mut effort = String::new();
                if !q.intents.is_empty() {
                    intent = self.answer(&q, classify::Task::Intent).await?;
                }
                if q.effort {
                    effort = self.answer(&q, classify::Task::Effort).await?;
                }
                q.parse(&intent, &effort)
            })
            .await;
        Classification {
            intent: d.verdict.intent,
            effort: d.verdict.effort,
        }
    }
    async fn answer(
        &self,
        q: &classify::Question,
        task: classify::Task,
    ) -> Result<String, classify::Failure> {
        use classify::Failure::*;
        let body = q.body(task, "").to_string();
        let bytes = body.as_bytes();
        let input = moepie_protocol::chat::Request::parse(bytes).ok_or(InvalidAnswer)?;
        let ask = Ask {
            protocol: Protocol::Chat,
            model: &input.model,
            body: bytes,
            input: Some(&input),
            stream: false,
            headers: &Default::default(),
            socket_caller: None,
            beta: false,
            purpose: Purpose::Classify,
        };
        // The group chose the decision model. Keep caller and issuer caps,
        // blocked providers and account scope on the internal call.
        let mut gateway = self.g.clone();
        if let Some(who) = &mut gateway.identity {
            Arc::make_mut(who).models.clear();
        }
        let r = serve(gateway, self.frame.clone(), ask, None, Default::default()).await;
        if !r.status().is_success() {
            return Err(Transport);
        }
        let body = axum::body::to_bytes(r.into_body(), 1 << 20)
            .await
            .map_err(|_| Transport)?;
        let v: serde_json::Value = serde_json::from_slice(&body).map_err(|_| InvalidAnswer)?;
        v["choices"][0]["message"]["content"]
            .as_str()
            .map(str::to_owned)
            .ok_or(InvalidAnswer)
    }
}

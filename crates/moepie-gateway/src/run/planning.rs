use super::*;
use crate::{
    classify,
    plan::{Classification, NoRoute, PlanError, Query, RuleNeed, View},
};
use moepie_core::routes::{Mode, Planning, TimeZone, groups::RuleRequest};
use moepie_protocol::ir::Content;

fn unavailable() -> NoRoute {
    NoRoute {
        status: 503,
        message: "routing information unavailable".into(),
        ..Default::default()
    }
}
impl Request {
    async fn readings(&mut self) -> Result<(), NoRoute> {
        let services = self.g.services();
        if let Some(accounts) = &services.accounts {
            self.readings = tokio::time::timeout(
                Duration::from_secs(5),
                accounts.readings(&self.frame.generation, self.now()),
            )
            .await
            .ok()
            .flatten()
            .ok_or_else(unavailable)?;
        }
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
        Ok(())
    }
    pub(super) async fn select(&mut self, ask: &Ask<'_>) -> Result<(), NoRoute> {
        let query = Query {
            request: Some(&self.ir),
            ..Query::from(ask)
        };
        let generation = &self.frame.generation;
        let resolved = plan::resolve(generation, &self.frame.directory, &query)?;
        let compact = resolved.root.is_some_and(|(g, ms)| {
            let enabled =
                |group: &moepie_core::routes::groups::Group| group.live().iter().any(|r| r.compact);
            (enabled(g) || ms.iter().any(|m| m.via.iter().any(|sub| enabled(sub))))
                && super::compact::matches(ask.headers, &self.ir)
        });
        self.budget_model = resolved.target;
        self.reserve_key(ask).await?;
        self.readings().await?;
        self.choose(ask, compact).await
    }
    pub(super) async fn reserve_key(&mut self, ask: &Ask<'_>) -> Result<(), NoRoute> {
        if let Some(b) = &self.g.services().billing
            && ask.purpose != Purpose::Count
        {
            self.key = Some(
                b.take(self, None, self.budget_model.clone(), ask.body.len() as i64)
                    .await
                    .map_err(|delay| NoRoute {
                        status: if delay.is_some() { 429 } else { 503 },
                        message: "gateway budget unavailable".into(),
                        retry_after: delay,
                        ..Default::default()
                    })?,
            );
        }
        Ok(())
    }
    async fn choose(&mut self, ask: &Ask<'_>, compact: bool) -> Result<(), NoRoute> {
        let generation = &self.frame.generation;
        let defaults = generation.settings.group_defaults();
        let query = Query {
            request: Some(&self.ir),
            ..Query::from(ask)
        };
        let zone = TimeZone::system();
        let mut budget = classify::Budget::new(generation.settings.classify_wait());
        let mut mode = Mode::Peek;
        let mut turns = Default::default();
        let images = self
            .ir
            .turns
            .iter()
            .flat_map(|t| &t.parts)
            .any(|p| matches!(p.content, Content::Image { .. }));
        loop {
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
                let result = plan::filtered(
                    generation,
                    &mut self.g.listener.scheduler.lock().unwrap(),
                    &view,
                    &query,
                    |c| {
                        (!images
                            || self
                                .entry(c)
                                .is_none_or(|e| e.model.image_input != Some(false)))
                            && self
                                .g
                                .services()
                                .accounts
                                .as_ref()
                                .is_none_or(|a| a.eligible(ask.body, c))
                    },
                );
                turns = view.turns;
                result
            });
            match result {
                Ok(_) if mode == Mode::Peek && ask.purpose != Purpose::Count => {
                    mode = Mode::Advance
                }
                Ok(mut p) => {
                    if mode == Mode::Peek {
                        p.routing_key = None;
                    }
                    if ask.protocol == Protocol::Responses
                        && self
                            .g
                            .services()
                            .accounts
                            .as_ref()
                            .is_some_and(|a| a.checkpoint(ask.body))
                    {
                        p.unlisted.clear();
                    }
                    self.plan = p;
                    self.routed();
                    return Ok(());
                }
                Err(PlanError::Refused(e)) => return Err(e),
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

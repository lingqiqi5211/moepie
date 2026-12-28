//! A direct Codex sign-in is one request-local lane. It never borrows a
//! configured account's token, proxy, cooldown or affinity.
use super::*;
use crate::{
    codex::{
        backend::{Entry, clean},
        dispatch::Attempt,
        upstream,
    },
    prepare::{Delivery, Prepared},
    send::Backend,
    translate::Tools,
};
use moepie_core::{
    providers::{Model, ProviderSettings},
    routes::{
        self,
        groups::{Member, Policy},
    },
};
use moepie_protocol::{quirks::Rules, textcalls::Names};

impl Request {
    pub(super) fn relaying(&self) -> bool {
        matches!(self.g.backend, Entry::Relay { .. })
    }
    pub(super) async fn select_relay(&mut self, ask: &Ask<'_>) -> Result<(), Response> {
        self.budget_model = format!("codex/{}", ask.model);
        self.reserve_key(ask).await?;
        let key = "codex@client";
        let member = Member {
            id: self.budget_model.clone(),
            model: ask.model.into(),
            provider: "codex".into(),
            ..Default::default()
        };
        let pool = routes::Pool {
            candidates: vec![routes::Candidate {
                key,
                agent: "codex",
                ..Default::default()
            }],
            ..Default::default()
        };
        let row = routes::Scheduler::default()
            .provider(
                &member,
                pool,
                &routes::Planning {
                    now: self.now(),
                    rests: &Default::default(),
                    prices: None,
                    defaults: &self.frame.generation.settings.group_defaults(),
                    mode: routes::Mode::Peek,
                },
            )
            .rows
            .pop()
            .ok_or_else(|| {
                crate::failure(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Codex sign-in unavailable",
                    ask.protocol,
                )
            })?;
        let mut provider = ProviderSettings::new("codex");
        provider.proxy = crate::codex::backend::proxy(&self.frame).map(str::to_owned);
        let candidate = Candidate {
            provider: Arc::new(provider),
            credential: Credential::Account {
                id: "client".into(),
                agent: "codex".into(),
                user: String::new(),
            },
            row,
            policy: Policy {
                patience: 0,
                first_token: 0,
                sink: false,
            },
            fallback: false,
            place: 1,
        };
        self.account = self
            .constrain(ask, std::slice::from_ref(&candidate))
            .map_err(|e| self.no_route(e, ask.protocol))?;
        self.plan.scope.clone_from(&self.budget_model);
        self.plan.order.push(candidate);
        self.routed();
        Ok(())
    }
    pub(super) fn relay_attempt<'a>(
        &self,
        model: &'a Model,
        c: &Candidate,
        ask: &Ask<'_>,
        pending: Option<Pending>,
    ) -> Result<Prepared<'a>, Box<Response>> {
        let mut h = ask.headers.clone();
        clean(&mut h);
        let (rest, query) = self.g.backend.path();
        let relay = upstream::Relay {
            method: axum::http::Method::POST,
            rest,
            query,
            headers: &h,
        };
        let target = moepie_protocol::quirks::codex::Target {
            rules: Rules::new("", "", ask.model),
            account: moepie_protocol::quirks::codex::Account::Codex,
        };
        let data = target.ids(ask.body.to_vec(), false);
        let prepared = upstream::relay(relay, data, None).map_err(|_| {
            Box::new(crate::failure(
                StatusCode::BAD_REQUEST,
                "invalid Codex request",
                ask.protocol,
            ))
        })?;
        let rules = Rules::new(
            prepared.request.url().host_str().unwrap_or_default(),
            "",
            ask.model,
        );
        let repairs = rules.repairs(ask.protocol, ask.body);
        let attempt = Attempt::Codex(prepared, "codex@client".into(), None);
        Ok(Prepared {
            encoding: crate::prepare::Encoding::account(
                &self.g,
                c,
                ask.protocol,
                &model.upstream,
                attempt.url(),
            ),
            body: axum::body::Bytes::copy_from_slice(attempt.bytes()),
            backend: Backend::Account(attempt),
            delta: None,
            delivery: Delivery {
                provider: &model.provider,
                dest: Protocol::Responses,
                tools: Tools::Native(Names::native(ask.protocol, ask.body)),
                repairs,
                zen_free: None,
                recall: None,
                pending,
            },
        })
    }
}

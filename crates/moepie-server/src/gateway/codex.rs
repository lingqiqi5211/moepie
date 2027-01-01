//! Production signing for the built-in Codex subscription provider.
pub(super) mod maintenance;
mod models;
mod quota;

use crate::{
    live::Runtime,
    signin::{
        Network, Renewals,
        codex::{Reason, RoutePolicy},
    },
};
use moepie_core::{
    accounts::{
        AccountKey, Discovery, Store,
        codex::{self, ID},
    },
    allowance::Limit,
    clock::Timestamp,
    logins::{Error, proxy::Route, rotation_lock},
};
use moepie_gateway::{
    codex::host::{Catalog, Checkout, GENERIC_PROMPT, Login, Refresh, Signed, Ultra},
    live::{Accounts, Frame, Generation, ReadingScope},
    plan::{Candidate, Credential, Readings},
};
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

const VERSION: &str = "0.169.1";
const REFRESH_LEAD: Duration = Duration::from_secs(5 * 60);

type Work<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Clone)]
pub(super) struct Host {
    runtime: Arc<Runtime>,
    renewals: Arc<Renewals>,
    quotas: Arc<quota::Cache>,
    models: Arc<models::Cache>,
}

impl Host {
    pub(super) fn new(runtime: Arc<Runtime>, renewals: Arc<Renewals>) -> Self {
        Self {
            runtime,
            renewals,
            quotas: Arc::default(),
            models: Arc::default(),
        }
    }

    fn authorization(
        &self,
        frame: &Frame,
        candidate: &Candidate,
        test_off: bool,
    ) -> Result<Authorized, Error> {
        let Credential::Account { id, agent, user } = &candidate.credential else {
            return Err(Error::Conflict);
        };
        if candidate.provider.id != ID || agent != ID {
            return Err(Error::Conflict);
        }
        let key = AccountKey {
            provider: ID.into(),
            id: id.clone(),
        };
        let snapshot = frame
            .subscriptions
            .as_ref()
            .ok_or(Error::Storage)?
            .snapshot(&frame.generation, self.runtime.clock.now())?;
        let seat = snapshot
            .codex_credentials
            .get(&key)
            .ok_or(Error::Conflict)?;
        Ok(Authorized {
            generation: frame.generation.clone(),
            policy: Arc::new(RoutePolicy::new(&frame.generation, &candidate.provider)),
            key,
            user: user.clone(),
            seat: seat.observed.seat.clone(),
            access_only: seat.access_only,
            model: Some(candidate.row.member.model.clone()),
            test_off,
        })
    }

    async fn issue(
        &self,
        frame: &Frame,
        candidate: &Candidate,
        test_off: bool,
    ) -> Result<Signed, Error> {
        let ask = self.authorization(frame, candidate, test_off)?;
        let mut actual = self.ready(&ask, None).await?;
        let slug = slug(&ask.generation, candidate);
        let (models::Selection { prompt, ultra }, waited) =
            self.models.selection(&actual, slug).await;
        if waited {
            let checked = self.checkout(&ask).await?;
            if !actual.checkout.snapshot.ptr_eq(&checked.checkout.snapshot)
                || actual.checkout.observed != checked.checkout.observed
                || actual.checkout.access_only != checked.checkout.access_only
            {
                return Err(Error::Conflict);
            }
            actual = checked;
        }
        actual.checkout.ultra = ultra;
        let access = String::from_utf8(actual.auth.access().0).map_err(|_| Error::Unavailable)?;
        Ok(Signed {
            login: Login::ChatGpt {
                id: ask.key.id,
                token: access,
                account: actual.auth.account_id,
                version: VERSION.to_owned(),
                platform: platform(),
                prompt: if prompt.is_empty() {
                    GENERIC_PROMPT.to_owned()
                } else {
                    prompt
                },
            },
            codex: Some(Box::new(actual.checkout)),
        })
    }

    async fn ready(&self, ask: &Authorized, usage: Option<&quota::Flight>) -> Result<Ready, Error> {
        let prior = self.checkout(ask).await?;
        if prior.checkout.access_only || !expiring(&prior.auth, self.runtime.clock.now()) {
            return Ok(prior);
        }
        if let Some(flight) = usage {
            flight.recovering(&prior.checkout);
        }
        self.renew(ask, &prior.checkout, Reason::Expiry).await
    }

    async fn checkout(&self, ask: &Authorized) -> Result<Ready, Error> {
        let ask = ask.clone();
        let rt = self.runtime.clone();
        let scope = (ask.policy.clone(), ask.user.clone());
        let ready = blocking(move || ask.checkout(&rt)).await?;
        self.quotas.confirm(&ready.checkout, scope);
        Ok(ready)
    }

    async fn renew(
        &self,
        ask: &Authorized,
        prior: &Checkout,
        reason: Reason,
    ) -> Result<Ready, Error> {
        let next = self
            .renewals
            .renew_for_admission(
                ask.key.clone(),
                prior.observed.clone(),
                reason,
                (ask.policy.clone(), ask.user.clone()),
            )
            .await?;
        let fresh = self.checkout(ask).await?;
        if fresh.checkout.access_only || fresh.checkout.observed != next.observed {
            return Err(Error::Conflict);
        }
        Ok(fresh)
    }

    async fn rejected(&self, checkout: &Checkout, body: &[u8]) -> bool {
        let expired = expired_reply(body);
        let revoked = moepie_core::outage::revoked_sign_in(401, body);
        if checkout.access_only && (expired || revoked) {
            let _ = self.mark_access_only(checkout).await;
            true
        } else if expired || revoked {
            // Renewal owns the operation after subscription, including when
            // the downstream disconnects while awaiting its result.
            let _ = tokio::time::timeout(
                Duration::from_secs(20),
                self.renewals.renew_for(
                    checkout.key.clone(),
                    checkout.observed.clone(),
                    Reason::Unauthorized,
                ),
            )
            .await;
            true
        } else {
            false
        }
    }

    async fn mark_access_only(&self, checkout: &Checkout) -> Result<(), Error> {
        let rt = self.runtime.clone();
        let checkout = checkout.clone();
        blocking(move || {
            rt.poll().map_err(|_| Error::Storage)?;
            let frame = rt.pin();
            let local = rt.codex.as_ref().ok_or(Error::Unavailable)?;
            let db = frame.accounts.as_ref().ok_or(Error::Storage)?;
            local.reject_access_only(db, &checkout.key, &checkout.observed, rt.clock.now())
        })
        .await
    }

    async fn mark_renewed(&self, ready: Ready) -> Result<(), Error> {
        let rt = self.runtime.clone();
        let Ready { auth, checkout, .. } = ready;
        blocking(move || {
            let _rotation = rotation_lock(&rt.root, Duration::from_secs(60))?;
            rt.poll().map_err(|_| Error::Storage)?;
            let frame = rt.pin();
            let local = rt.codex.as_ref().ok_or(Error::Unavailable)?;
            let db = frame.accounts.as_ref().ok_or(Error::Storage)?;
            let now = rt.clock.now();
            let current = local.checkout(db, &checkout.key, now)?;
            // A home rejection is recorded against the refresh token. Check
            // the pair that backed the rejected GET before marking the current one.
            if current.access_only
                || current.auth.observed()? != checkout.observed
                || current.auth.refresh() != auth.refresh()
            {
                return Err(Error::Conflict);
            }
            current.refused(local, db, now)?;
            rt.reload().map_err(|_| Error::Storage)?;
            Ok(())
        })
        .await
    }
}

fn slug<'a>(generation: &'a Generation, candidate: &'a Candidate) -> &'a str {
    generation
        .groups
        .lookup(&format!("{ID}/{}", candidate.row.member.model))
        .map(|entry| entry.upstream.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&candidate.row.member.model)
}

impl Accounts for Host {
    fn codex_ultra(&self, frame: &Frame, candidate: &Candidate, now: Timestamp) -> Ultra {
        let Credential::Account { id, agent, .. } = &candidate.credential else {
            return Ultra::Unknown;
        };
        if candidate.provider.id != ID || agent != ID {
            return Ultra::Unknown;
        }
        let Some(snapshot) = frame
            .subscriptions
            .as_ref()
            .and_then(|s| s.snapshot(&frame.generation, now).ok())
        else {
            return Ultra::Unknown;
        };
        let key = AccountKey {
            provider: ID.into(),
            id: id.clone(),
        };
        self.models
            .ultra(&key, &snapshot, slug(&frame.generation, candidate))
    }

    fn readings<'a>(
        &'a self,
        generation: &'a Generation,
        now: Timestamp,
    ) -> Work<'a, Option<Readings>> {
        Box::pin(async move { super::current_readings(&self.runtime, generation, now) })
    }

    fn frame_readings<'a>(
        &'a self,
        frame: &'a Frame,
        now: Timestamp,
    ) -> Work<'a, Option<Readings>> {
        Box::pin(self.read_frame(frame, now, ReadingScope::default()))
    }

    fn route_readings<'a>(
        &'a self,
        frame: &'a Frame,
        now: Timestamp,
        scope: ReadingScope<'a>,
    ) -> Work<'a, Option<Readings>> {
        Box::pin(self.read_frame(frame, now, scope))
    }

    fn sign<'a>(
        &'a self,
        frame: &'a Frame,
        candidate: &'a Candidate,
        _now: Timestamp,
        test_off: bool,
    ) -> Work<'a, Result<Signed, Refresh>> {
        Box::pin(async move {
            self.issue(frame, candidate, test_off)
                .await
                .map_err(|e| match e {
                    Error::Refused | Error::Expired => Refresh::Revoked,
                    Error::Timeout => Refresh::Timeout,
                    _ => Refresh::Unavailable,
                })
        })
    }

    fn codex_reset_week<'a>(
        &'a self,
        frame: &'a Frame,
        candidate: &'a Candidate,
        began: tokio::time::Instant,
    ) -> Work<'a, bool> {
        Box::pin(self.reset_week(frame, candidate, began))
    }

    fn codex_unauthorized<'a>(&'a self, checkout: &'a Checkout, body: &'a [u8]) -> Work<'a, bool> {
        Box::pin(self.rejected(checkout, body))
    }

    fn codex_limits(&self, checkout: &Checkout, sent: tokio::time::Instant, limits: Vec<Limit>) {
        self.quotas
            .note(checkout, sent, limits, quota::Sample::Reply);
    }

    fn catalog(&self, _: &str, _: &axum::http::HeaderMap, _: &str) -> Catalog {
        Catalog {
            prompt: GENERIC_PROMPT.into(),
            ..Default::default()
        }
    }
}

struct Ready {
    auth: codex::Auth,
    checkout: Checkout,
    network: Network,
}
impl Ready {
    fn get(&self, url: &str) -> Result<reqwest::Request, Error> {
        use reqwest::{Method, Request, header};
        let mut request = Request::new(Method::GET, url.parse().map_err(|_| Error::Network)?);
        if let Some(local) = self.checkout.loopback {
            local.apply(request.url_mut());
        }
        let h = request.headers_mut();
        let access = self.auth.access();
        let token = std::str::from_utf8(&access.0).map_err(|_| Error::Unavailable)?;
        let mut auth = header::HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| Error::Unavailable)?;
        auth.set_sensitive(true);
        h.insert(header::AUTHORIZATION, auth);
        h.insert(
            "chatgpt-account-id",
            self.auth
                .account_id
                .parse()
                .map_err(|_| Error::Unavailable)?,
        );
        h.insert(
            "originator",
            header::HeaderValue::from_static("codex_cli_rs"),
        );
        h.insert(
            header::ACCEPT,
            header::HeaderValue::from_static("application/json"),
        );
        h.insert(
            header::USER_AGENT,
            format!("codex_cli_rs/{VERSION} {}", platform())
                .parse()
                .map_err(|_| Error::Unavailable)?,
        );
        Ok(request)
    }
}

#[derive(Clone)]
struct Authorized {
    generation: Arc<Generation>,
    policy: Arc<RoutePolicy>,
    key: AccountKey,
    user: String,
    seat: String,
    access_only: bool,
    model: Option<String>,
    test_off: bool,
}
impl Authorized {
    // Re-read the authoritative row after admission and again after renewal.
    // A token rotation may publish a new frame without changing authorization.
    fn checkout(&self, rt: &Runtime) -> Result<Ready, Error> {
        let checked_at = tokio::time::Instant::now();
        rt.poll().map_err(|_| Error::Storage)?;
        let frame = rt.pin();
        let g = &frame.generation;
        let now = rt.clock.now();
        let provider = g.providers.get(ID).ok_or(Error::Conflict)?;
        if !frame.skipped.is_empty()
            || !codex::eligible(&g.providers)
            || !self.policy.matches(g, provider)
            || g.settings
                .provider_off_until
                .get(ID)
                .is_some_and(|at| *at > now)
            || self
                .model
                .as_ref()
                .is_some_and(|model| g.groups.model_disabled(ID, model))
        {
            return Err(Error::Conflict);
        }
        let db = frame.accounts.as_ref().ok_or(Error::Storage)?;
        let snapshot = db.snapshot(&g.local_inputs, now)?;
        if !matches!(
            snapshot.discovery,
            Discovery::Enabled | Discovery::Recovered
        ) || snapshot.unavailable.contains(ID)
        {
            return Err(Error::Storage);
        }
        let row = snapshot
            .accounts
            .get(ID)
            .and_then(|rows| rows.iter().find(|row| row.login.key == self.key))
            .ok_or(Error::Missing)?;
        if row.login.user != self.user
            || row.login.agent != ID
            || row.login.lapsed.is_some()
            || (!row.login.enabled() && !self.test_off)
        {
            return Err(Error::Conflict);
        }
        if let Some(model) = &self.model {
            let model_id = format!("{ID}/{model}");
            let old = self.generation.groups.lookup(&model_id);
            let current = g.groups.lookup(&model_id);
            let route = |e: &moepie_core::catalog::Entry| (e.original.clone(), e.upstream.clone());
            if old.map(route) != current.map(route)
                || (!model.eq_ignore_ascii_case("codex-auto-review")
                    && row.models.as_ref().is_some_and(|list| {
                        !list.is_empty()
                            && !list
                                .iter()
                                .any(|m| m == model || current.is_some_and(|e| m == &e.original))
                    }))
            {
                return Err(Error::Conflict);
            }
        }
        let local = rt.codex.as_ref().ok_or(Error::Unavailable)?;
        let login = local.checkout(db, &self.key, now)?;
        let observed = login.auth.observed()?;
        if login.user != row.login.user
            || observed.seat != self.seat
            || login.access_only != self.access_only
            || snapshot
                .codex_credentials
                .get(&self.key)
                .is_none_or(|scope| {
                    scope.observed != observed || scope.access_only != login.access_only
                })
            || !Arc::ptr_eq(&g.local_inputs, &rt.pin().generation.local_inputs)
        {
            return Err(Error::Conflict);
        }
        let route = Route::choose(provider, Some(&login.user), None)?;
        let checkout = Checkout {
            key: self.key.clone(),
            observed,
            access_only: login.access_only,
            proxy: route.choice().map(str::to_owned),
            snapshot: Arc::downgrade(&snapshot),
            checked_at,
            ultra: Ultra::Unknown,
            loopback: rt
                .codex_fixture
                .and_then(moepie_gateway::codex::host::Loopback::new),
        };
        Ok(Ready {
            auth: login.auth,
            checkout,
            network: Network::new(frame.connections.clients.clone(), &route),
        })
    }
}

fn expiring(auth: &codex::Auth, now: Timestamp) -> bool {
    auth.expires
        .is_some_and(|expires| expires <= now.checked_add(REFRESH_LEAD).unwrap_or(Timestamp::MAX))
}

fn expired_reply(body: &[u8]) -> bool {
    let text = String::from_utf8_lossy(body).to_ascii_lowercase();
    text.contains("authentication token is expired")
        || text.contains("authentication token has expired")
        || text.contains("please try refreshing it")
        || text
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|word| word == "token_expired")
}

fn platform() -> String {
    let (os, terminal) = match std::env::consts::OS {
        "macos" => ("Mac OS", "Apple_Terminal/455"),
        "windows" => ("Windows", "WindowsTerminal"),
        _ => ("Linux", "xterm-256color"),
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        arch => arch,
    };
    format!("({os}; {arch}) {terminal}")
}

async fn blocking<T: Send + 'static>(
    action: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(action)
        .await
        .map_err(|_| Error::Unavailable)?
}

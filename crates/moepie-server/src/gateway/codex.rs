//! Production signing for the built-in Codex subscription provider.
use crate::{
    live::Runtime,
    signin::{Renewals, codex::Reason},
};
use moepie_core::{
    accounts::{
        AccountKey, Discovery, Store,
        codex::{self, ID},
    },
    clock::Timestamp,
    logins::{Error, proxy::Route},
};
use moepie_gateway::{
    codex::host::{Checkout, Login, Refresh, Signed},
    live::{Accounts, Frame, Generation, Subscriptions},
    plan::{Candidate, Credential, Readings},
};
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

const VERSION: &str = "0.169.1";
const REFRESH_LEAD: Duration = Duration::from_secs(5 * 60);

type Work<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub(super) struct Host {
    runtime: Arc<Runtime>,
    renewals: Arc<Renewals>,
}

impl Host {
    pub(super) fn new(runtime: Arc<Runtime>, renewals: Arc<Renewals>) -> Self {
        Self { runtime, renewals }
    }

    async fn issue(
        &self,
        frame: &Frame,
        candidate: &Candidate,
        test_off: bool,
    ) -> Result<Signed, Error> {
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
        let ask = Authorized {
            generation: frame.generation.clone(),
            key,
            user: user.clone(),
            model: candidate.row.member.model.clone(),
            revision: candidate.provider.revision(),
            test_off,
        };
        let runtime = self.runtime.clone();
        let (ask, prior) = blocking(move || {
            let old = ask.checkout(&runtime)?;
            Ok((ask, old))
        })
        .await?;
        let observed = prior.0.auth.observed()?;
        let (actual, proxy) =
            if !prior.0.access_only && expiring(&prior.0.auth, self.runtime.clock.now()) {
                let renewed = self
                    .renewals
                    .renew_for(ask.key.clone(), observed, Reason::Expiry)
                    .await?;
                let runtime = self.runtime.clone();
                blocking(move || {
                    let (actual, proxy) = ask.checkout(&runtime)?;
                    if actual.access_only || actual.auth.observed()? != renewed.observed {
                        return Err(Error::Conflict);
                    }
                    Ok((actual, proxy))
                })
                .await?
            } else {
                prior
            };
        let access = String::from_utf8(actual.auth.access().0).map_err(|_| Error::Unavailable)?;
        let observed = actual.auth.observed()?;
        let id = id.clone();
        Ok(Signed {
            login: Login::ChatGpt {
                id: id.clone(),
                token: access,
                account: actual.auth.account_id,
                version: VERSION.to_owned(),
                platform: platform(),
                prompt: String::new(),
            },
            codex: Some(Box::new(Checkout {
                key: AccountKey {
                    provider: ID.into(),
                    id,
                },
                observed,
                access_only: actual.access_only,
                proxy,
            })),
        })
    }

    async fn rejected(&self, checkout: &Checkout, body: &[u8]) -> bool {
        let expired = expired_reply(body);
        let revoked = moepie_core::outage::revoked_sign_in(401, body);
        if checkout.access_only && (expired || revoked) {
            let rt = self.runtime.clone();
            let key = checkout.key.clone();
            let observed = checkout.observed.clone();
            let _ = blocking(move || {
                rt.poll().map_err(|_| Error::Storage)?;
                let frame = rt.pin();
                let local = rt.codex.as_ref().ok_or(Error::Unavailable)?;
                let db = frame.accounts.as_ref().ok_or(Error::Storage)?;
                local.reject_access_only(db, &key, &observed, rt.clock.now())
            })
            .await;
            true
        } else if expired {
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
}

impl Accounts for Host {
    fn readings<'a>(
        &'a self,
        generation: &'a Generation,
        now: Timestamp,
    ) -> Work<'a, Option<Readings>> {
        Box::pin(async move {
            let server = self.runtime.pin();
            if !std::ptr::eq(generation, server.generation.as_ref()) {
                return None;
            }
            match &server.accounts {
                Some(library) => Subscriptions::new(library.clone()).read(generation, now),
                None => Some(Readings::default()),
            }
        })
    }

    fn frame_readings<'a>(
        &'a self,
        frame: &'a Frame,
        now: Timestamp,
    ) -> Work<'a, Option<Readings>> {
        Box::pin(async move { frame.subscription_readings(now) })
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

    fn codex_unauthorized<'a>(&'a self, checkout: &'a Checkout, body: &'a [u8]) -> Work<'a, bool> {
        Box::pin(self.rejected(checkout, body))
    }
}

struct Authorized {
    generation: Arc<Generation>,
    key: AccountKey,
    user: String,
    model: String,
    revision: String,
    test_off: bool,
}
impl Authorized {
    // Re-read the authoritative row after admission and again after renewal.
    // A token rotation may publish a new frame without changing authorization.
    fn checkout(&self, rt: &Runtime) -> Result<(codex::Checkout, Option<String>), Error> {
        rt.poll().map_err(|_| Error::Storage)?;
        let frame = rt.pin();
        let g = &frame.generation;
        let now = rt.clock.now();
        let provider = g.providers.get(ID).ok_or(Error::Conflict)?;
        if !frame.skipped.is_empty()
            || !codex::eligible(&g.providers)
            || provider.revision() != self.revision
            || self.generation.settings.proxy != g.settings.proxy
            || g.settings
                .provider_off_until
                .get(ID)
                .is_some_and(|at| *at > now)
            || g.groups.model_disabled(ID, &self.model)
        {
            return Err(Error::Conflict);
        }
        let db = frame.accounts.as_ref().ok_or(Error::Storage)?;
        let snapshot = db.snapshot(&g.providers, now)?;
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
        let original = g
            .groups
            .lookup(&format!("{ID}/{}", self.model))
            .map(|entry| entry.original.as_str());
        if !self.model.eq_ignore_ascii_case("codex-auto-review")
            && row.models.as_ref().is_some_and(|list| {
                !list.is_empty()
                    && !list
                        .iter()
                        .any(|m| m == &self.model || Some(m.as_str()) == original)
            })
        {
            return Err(Error::Conflict);
        }
        let local = rt.codex.as_ref().ok_or(Error::Unavailable)?;
        let login = local.checkout(db, &self.key, now)?;
        if login.user != row.login.user || !Arc::ptr_eq(&frame.generation, &rt.pin().generation) {
            return Err(Error::Conflict);
        }
        let route = Route::choose(provider, Some(&login.user), None)?;
        Ok((login, route.choice().map(str::to_owned)))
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

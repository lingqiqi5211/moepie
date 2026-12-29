use super::*;
use crate::signin::{Material, renew::Request};
use moepie_core::{
    accounts::{Discovery, Store},
    fs_store::FileLock,
    providers::ProviderSettings,
};
use moepie_gateway::live::Generation;

#[derive(PartialEq, Eq)]
pub(crate) struct RoutePolicy {
    revision: String,
    proxy: String,
}
impl RoutePolicy {
    pub(crate) fn new(g: &Generation, provider: &ProviderSettings) -> Self {
        Self {
            revision: provider.revision(),
            proxy: g.settings.proxy.clone(),
        }
    }

    pub(crate) fn matches(&self, g: &Generation, provider: &ProviderSettings) -> bool {
        self.proxy == g.settings.proxy && self.revision == provider.revision()
    }
}

pub(crate) type RouteScope = (Arc<RoutePolicy>, String);

#[derive(Clone, Copy)]
pub enum Reason {
    Expiry,
    Unauthorized,
    Scheduled,
    Forced,
}
impl Reason {
    fn wire(self) -> &'static str {
        match self {
            Self::Expiry => "proactive_expiry",
            Self::Unauthorized => "unauthorized_recovery",
            Self::Scheduled => "scheduled",
            Self::Forced => "forced",
        }
    }
}
fn credential(auth: &Auth) -> Result<Credential, Error> {
    Ok(Credential {
        observed: auth.observed()?,
        access: auth.access(),
    })
}
fn pin(rt: &Runtime) -> Result<(Arc<crate::live::Frame>, Arc<Library>), Error> {
    rt.reload().map_err(|_| Error::Storage)?;
    let frame = rt.pin();
    let g = &frame.generation;
    let now = rt.clock.now();
    if !frame.skipped.is_empty()
        || g.providers.get(ID).is_none()
        || !codex::eligible(&g.providers)
        || g.settings
            .provider_off_until
            .get(ID)
            .is_some_and(|at| *at > now)
    {
        return Err(Error::Conflict);
    }
    let db = frame.accounts.clone().ok_or(Error::Storage)?;
    let snapshot = db.snapshot(&g.local_inputs, now)?;
    if !matches!(
        snapshot.discovery,
        Discovery::Enabled | Discovery::Recovered
    ) || snapshot.unavailable.contains(ID)
    {
        return Err(Error::Storage);
    }
    Ok((frame, db))
}
impl ChatGpt {
    pub fn renewals(self: &Arc<Self>, runtime: Arc<Runtime>) -> Arc<Renewals> {
        Renewals::new(
            runtime,
            [(ID.into(), self.clone() as Arc<dyn Refresh>)].into(),
        )
    }
    // Only Renewals calls this, after its cross-process lock has been acquired.
    pub(in crate::signin) async fn rotate(
        &self,
        rt: Arc<Runtime>,
        guard: FileLock,
        request: Request,
    ) -> Result<Arc<Credential>, Error> {
        let Request {
            target: (key, observed),
            reason,
            scope,
        } = request;
        let runtime = rt.clone();
        let local = self.local.clone();
        let (guard, frame, db, old) = blocking(move || {
            let (frame, db) = pin(&runtime)?;
            if let Some((policy, _)) = &scope {
                let g = &frame.generation;
                let provider = g.providers.get(ID).ok_or(Error::Conflict)?;
                if !policy.matches(g, provider) {
                    return Err(Error::Conflict);
                }
            }
            let old = local.rotation(&db, &key, runtime.clock.now())?;
            if scope.is_some_and(|(_, user)| old.user != user) {
                return Err(Error::Conflict);
            }
            Ok((guard, frame, db, old))
        })
        .await?;
        let current = credential(&old.auth)?;
        if current.observed.seat != observed.seat {
            return Err(Error::Conflict);
        }
        if current.observed != observed {
            return Ok(Arc::new(current));
        }
        let provider = frame.generation.providers.get(ID).ok_or(Error::Conflict)?;
        let route = Route::choose(provider, Some(&old.user), None)?;
        let net = Network::new(frame.connections.clients.clone(), &route);
        let result = timeout(
            Duration::from_secs(45),
            self.renew_token(&net, &old.auth, reason.wire()),
        )
        .await
        .map_err(|_| Error::Timeout)?;
        let local = self.local.clone();
        blocking(move || {
            let _guard = guard;
            let now = rt.clock.now();
            match result {
                Ok(next) => {
                    old.persist_after((&local, &db), &next, now, || pin(&rt).map(|(_, db)| db))?;
                    Ok(Arc::new(credential(&next)?))
                }
                Err(Error::Refused) => {
                    let (_, fresh) = pin(&rt)?;
                    old.refused(&local, &fresh, now)?;
                    rt.reload().map_err(|_| Error::Storage)?;
                    Err(Error::Refused)
                }
                Err(error) => Err(error),
            }
        })
        .await
    }
}
impl Refresh for ChatGpt {
    fn chatgpt(&self) -> Option<&ChatGpt> {
        Some(self)
    }
    fn inspect(&self, row: &SavedLogin) -> Result<Credential, Error> {
        credential(&codex::renewable(row)?)
    }
    fn refresh<'a>(&'a self, net: &'a Network, row: &'a SavedLogin) -> Operation<'a, Rotation> {
        Box::pin(async move {
            let old = codex::renewable(row)?;
            let next = self.renew_token(net, &old, Reason::Expiry.wire()).await?;
            Ok(Rotation {
                credential: credential(&next)?,
                material: Material::Auth {
                    auth: next.record()?,
                    plan: Some(next.plan),
                },
            })
        })
    }
}

use super::*;
use moepie_core::{
    accounts::{Discovery, Store},
    fs_store::FileLock,
    logins::Observed,
};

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
pub struct Hosts {
    pub sign_ins: SignIns,
    pub renewals: Arc<Renewals>,
}
impl Hosts {
    pub(crate) fn new(runtime: Arc<Runtime>) -> Self {
        let Some(local) = runtime.codex.clone() else {
            return Self {
                sign_ins: SignIns::new(runtime.clone(), Default::default()),
                renewals: Renewals::new(runtime, Default::default()),
            };
        };
        let adapter = Arc::new(ChatGpt::new(local, runtime.clock.clone()));
        Self {
            sign_ins: adapter.sign_ins(runtime.clone()),
            renewals: adapter.renewals(runtime),
        }
    }
    pub(crate) async fn shutdown(&self) {
        tokio::join!(self.sign_ins.shutdown(), self.renewals.shutdown());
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
    let snapshot = db.snapshot(&g.providers, now)?;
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
        key: AccountKey,
        observed: Observed,
        reason: Reason,
    ) -> Result<Arc<Credential>, Error> {
        let runtime = rt.clone();
        let local = self.local.clone();
        let (guard, frame, db, old) = blocking(move || {
            let (frame, db) = pin(&runtime)?;
            let old = local.rotation(&db, &key, runtime.clock.now())?;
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
                    old.persist_after(&local, &db, &next, now, || pin(&rt).map(|(_, db)| db))?;
                    Ok(Arc::new(credential(&next)?))
                }
                Err(Error::Refused) => {
                    let (_, fresh) = pin(&rt)?;
                    old.refused(&local, &fresh, now)?;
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
                auth: next.record()?,
                credential: credential(&next)?,
                plan: Some(next.plan),
            })
        })
    }
}

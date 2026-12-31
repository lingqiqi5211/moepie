use super::{Card, Failure, Frame, Host, keys};
use moepie_core::{
    providers::ProviderSettings,
    quotas::key::stepfun::{self, Session, Sessions},
};
use serde_json::Value;
use std::sync::Arc;
use tokio::time::{Instant, timeout_at};

pub(super) async fn read(
    host: &Host,
    frame: &Frame,
    p: &ProviderSettings,
    end: Instant,
) -> Result<Option<Card>, Failure> {
    let Some(site) = stepfun::site(p) else {
        return Ok(None);
    };
    let _claim = timeout_at(end, host.stepfun.lock())
        .await
        .map_err(|_| Failure::Temporary)?;
    let current = || Arc::ptr_eq(&host.runtime.pin().generation, &frame.generation);
    if !current() {
        return Ok(None);
    }
    let root = host.runtime.root.clone();
    let clock = host.runtime.clock.clone();
    let id = p.id.clone();
    let (file, session) = tokio::task::spawn_blocking(move || {
        let file = Arc::new(Sessions::new(&root, clock));
        let session = file.read(&id, site);
        (file, session)
    })
    .await
    .map_err(|_| Failure::Temporary)?;
    let Some(mut session) = session? else {
        return Ok(None);
    };
    let mut renewed = false;
    if session.expiring(host.runtime.clock.now()) {
        session = renew(frame, p, (site, end), &file, session).await?;
        renewed = true;
    }
    let usage = match send(frame, p, &session, (site, stepfun::WINDOWS), end).await {
        Err(Failure::Unauthorized) if !renewed => {
            session = renew(frame, p, (site, end), &file, session).await?;
            send(frame, p, &session, (site, stepfun::WINDOWS), end).await?
        }
        other => other?,
    };
    let status = send(frame, p, &session, (site, stepfun::STATUS), end)
        .await
        .unwrap_or_default();
    let mut card = stepfun::card(&usage, &status)?;
    session.redact(&mut card);
    Ok(current().then_some(card))
}

async fn renew(
    frame: &Frame,
    p: &ProviderSettings,
    (site, end): (&str, Instant),
    file: &Arc<Sessions>,
    old: Session,
) -> Result<Session, Failure> {
    let next = old.renewed(&send(frame, p, &old, (site, stepfun::RENEW), end).await?)?;
    let file = file.clone();
    tokio::task::spawn_blocking(move || {
        file.save(&old, &next)?;
        Ok(next)
    })
    .await
    .map_err(|_| Failure::Temporary)?
}

async fn send(
    frame: &Frame,
    p: &ProviderSettings,
    session: &Session,
    (site, path): (&str, &str),
    end: Instant,
) -> Result<Value, Failure> {
    let network = frame.network.as_ref().ok_or(Failure::Temporary)?;
    let req = session.request(site, path)?;
    timeout_at(end, async {
        let response = network
            .send_fixed(req, p.proxy.as_deref(), end)
            .await
            .map_err(|_| Failure::Temporary)?;
        keys::json(response).await
    })
    .await
    .unwrap_or(Err(Failure::Temporary))
}

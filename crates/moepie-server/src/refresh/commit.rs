//! Commit a validated listing before applying the model delta. Only a
//! conflicting provider edit after that commit can cause a local retry.
use super::*;
use moepie_core::catalog::RefreshInput;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ListError {
    Fetch(FetchError),
    /// Timestamp committed by this pair, if the listing was already saved.
    Provider(Option<Timestamp>),
    Revision,
}
impl From<FetchError> for ListError {
    fn from(error: FetchError) -> Self {
        Self::Fetch(error)
    }
}
impl From<ProviderError> for ListError {
    fn from(error: ProviderError) -> Self {
        match error.kind() {
            ProviderError::Conflict => Self::Revision,
            ProviderError::Io | ProviderError::Backup | ProviderError::Busy => Self::Provider(None),
            _ => Self::Fetch(FetchError::Conflict),
        }
    }
}

pub(super) fn refresh_list(
    runtime: &Runtime,
    frame: &Frame,
    p: &ProviderSettings,
    old: Option<&Live>,
    stop: &mut Stop,
) -> Result<(), ListError> {
    let fetcher = Fetcher::new(frame.connections.clients.as_ref());
    let fetch = async {
        if p.account_only && p.id == moepie_core::accounts::copilot::ID {
            crate::gateway::copilot::listing(runtime, frame).await
        } else {
            fetcher.fetch(p, &frame.db, old, runtime.clock.now()).await
        }
    };
    let result = run(stop, timeout(LIST_CHECK, fetch))
        .ok_or(FetchError::Conflict)?
        .map_err(|_| FetchError::Timeout)??;
    let (latest, cache) = validate(runtime, frame, p, old, stop)?;
    // Never serialize the filtered runtime set or edit isolated rows.
    let save = || cache.store(result.live.clone());
    let file = match ProviderFile::open(&runtime.root.join("v2/providers.json")) {
        Ok(file) => file,
        Err(ProviderError::Invalid | ProviderError::Field { .. }) if !latest.skipped.is_empty() => {
            return commit_pair(stop, save, || Ok(()));
        }
        Err(error) => return Err(error.into()),
    };
    if file
        .snapshot()
        .get(&p.id)
        .is_none_or(|row| row.revision() != p.revision())
    {
        return Err(FetchError::Conflict.into());
    }
    let pending = Pending {
        runtime,
        p,
        old,
        result: &result,
    };
    commit_pair(stop, save, || match pending.apply(&file, &latest) {
        Err(ListError::Provider(_)) => Err(ListError::Provider(result.live.timestamp())),
        other => other,
    })
}

pub(super) struct GoogleSource<'a> {
    pub runtime: &'a Runtime,
    pub frame: &'a Frame,
    pub provider: &'a ProviderSettings,
}

impl GoogleSource<'_> {
    pub(super) fn refresh(
        self,
        old: Option<&Live>,
        stop: &mut Stop,
        renewals: Option<&Arc<crate::signin::Renewals>>,
    ) -> Result<(), ListError> {
        let Self {
            runtime,
            frame,
            provider,
        } = self;
        let fetched = crate::gateway::google::listing(runtime, frame, &provider.id, old, renewals);
        let listed = run(stop, timeout(LIST_CHECK, fetched))
            .ok_or(FetchError::Conflict)?
            .map_err(|_| FetchError::Timeout)??;
        let (latest, cache) = validate(runtime, frame, provider, old, stop)?;
        listed.validate(&latest, &provider.id, runtime.clock.now())?;
        // The account directory is derived. Only its cache is written, even
        // when this provider also has an explicit settings row.
        commit_pair(stop, || cache.store(listed.live.clone()), || Ok(()))?;
        listed.remember();
        Ok(())
    }
}

fn validate(
    runtime: &Runtime,
    frame: &Frame,
    provider: &ProviderSettings,
    old: Option<&Live>,
    stop: &Stop,
) -> Result<(Arc<Frame>, LiveCache), ListError> {
    let latest = current_frame(runtime, frame, stop)?;
    let cache = LiveCache::new(&runtime.root.join("v2"), &provider.id);
    let baseline = cache
        .load()
        .ok()
        .flatten()
        .and_then(|v| v.value.timestamp());
    let now = runtime.clock.now();
    if baseline != old.and_then(Live::timestamp)
        || frame.deadline().is_some_and(|at| at <= now)
        || latest
            .generation
            .providers
            .get(&provider.id)
            .is_none_or(|row| !row.enabled || row.revision() != provider.revision())
    {
        return Err(FetchError::Conflict.into());
    }
    Ok((latest, cache))
}

struct Pending<'a> {
    runtime: &'a Runtime,
    p: &'a ProviderSettings,
    old: Option<&'a Live>,
    result: &'a Refresh,
}

impl Pending<'_> {
    fn apply(&self, file: &ProviderFile, latest: &Frame) -> Result<(), ListError> {
        let apply = |p: &ProviderSettings, frame: &Frame| {
            self.result.apply(
                file,
                RefreshInput {
                    source: p,
                    old: self.old,
                    prefs: &frame.generation.settings.preferences,
                    db: &frame.db,
                },
            )
        };
        retry_conflicts(apply(self.p, latest).map_err(Into::into), || {
            // Drain a started pair even on shutdown. Reload also evaluates
            // temporary stops, and ProviderFile::update still checks the revision.
            self.runtime
                .reload()
                .map_err(|_| ListError::Provider(None))?;
            let frame = self.runtime.pin();
            let row = frame
                .generation
                .providers
                .get(&self.p.id)
                .ok_or(FetchError::Conflict)?;
            if !Arc::ptr_eq(&frame.connections, &latest.connections)
                || !compatible(self.p, row)
                || frame
                    .generation
                    .catalog
                    .listing(&row.id)
                    .and_then(|l| l.fetched_at)
                    != self.result.live.timestamp()
            {
                return Err(FetchError::Conflict.into());
            }
            apply(row, &frame).map_err(Into::into)
        })
    }
}

fn compatible(before: &ProviderSettings, row: &ProviderSettings) -> bool {
    // A rule edit can reuse the fetched list. Changing its source or the
    // credentials used to assemble it invalidates both additions and removals.
    fn models_url(p: &ProviderSettings) -> Option<&str> {
        p.discovery.get("modelsURL").map(|v| v.get())
    }
    row.enabled
        && row.endpoints == before.endpoints
        && row.decide == before.decide
        && row.preset == before.preset
        && models_url(row) == models_url(before)
        && row.headers == before.headers
        && row.auth_header == before.auth_header
        && row.proxy == before.proxy
        && row.keys.len() == before.keys.len()
        && row.keys.iter().zip(&before.keys).all(|(new, old)| {
            new.id == old.id
                && new.enabled == old.enabled
                && new.off_until == old.off_until
                && new.plan == old.plan
                && new.protocol == old.protocol
                && new.secret() == old.secret()
                && row.proxy_for(new) == before.proxy_for(old)
        })
}

fn retry_conflicts(
    mut result: Result<(), ListError>,
    mut retry: impl FnMut() -> Result<(), ListError>,
) -> Result<(), ListError> {
    for _ in 0..2 {
        if result != Err(ListError::Revision) {
            return result;
        }
        result = retry();
    }
    match result {
        Err(ListError::Revision) => Err(ListError::Provider(None)),
        other => other,
    }
}

pub(super) fn commit_pair(
    stop: &Stop,
    save: impl FnOnce() -> Result<(), FetchError>,
    apply: impl FnOnce() -> Result<(), ListError>,
) -> Result<(), ListError> {
    if stopping(stop) {
        return Err(FetchError::Conflict.into());
    }
    save()?;
    apply()
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/tests/live_refresh/conflicts.rs"]
mod conflicts;

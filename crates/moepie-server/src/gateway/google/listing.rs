//! Account catalog reads, last good observations and their commit guard.
use super::*;
use moepie_core::catalog::Model;
use serde_json::value::RawValue;
use std::collections::HashSet;

const MAX_SEATS: usize = 16;

struct Input {
    key: AccountKey,
    user: String,
    record: Box<RawValue>,
    project: Option<String>,
}

pub(super) struct Observation {
    user: String,
    project: String,
    models: Vec<Model>,
}

fn inputs(frame: &Active, id: &str, now: Timestamp) -> Result<Vec<Input>, FetchError> {
    let library = frame.accounts.as_ref().ok_or(FetchError::Empty)?;
    let snapshot = library
        .snapshot(&frame.generation.local_inputs, now)
        .map_err(|_| FetchError::Conflict)?;
    if !matches!(
        snapshot.discovery,
        Discovery::Enabled | Discovery::Recovered
    ) || snapshot.unavailable.contains(id)
    {
        return Err(FetchError::Conflict);
    }
    let rows = snapshot.accounts.get(id).ok_or(FetchError::Empty)?;
    let saved = library.saved(id).map_err(|_| FetchError::Conflict)?;
    rows.iter()
        .filter(|a| a.login.enabled() && a.mode == Mode::Proxy)
        .take(MAX_SEATS)
        .map(|account| {
            let key = &account.login.key;
            let row = saved.get(key).map_err(|_| FetchError::Conflict)?;
            if row.hidden || row.login.agent != id || row.login.user != account.login.user {
                return Err(FetchError::Conflict);
            }
            Ok(Input {
                key: key.clone(),
                user: row.login.user,
                record: row.record,
                project: None,
            })
        })
        .collect()
}

pub(crate) struct Listed {
    pub(crate) live: Live,
    inputs: Vec<Input>,
    fresh: Vec<(Seat, Observation)>,
}

impl Listed {
    /// Reread after the HTTP exchange so removed, disabled or edited seats do
    /// not publish their old result, even if their provider revision is unchanged.
    pub(crate) fn validate(
        &self,
        frame: &Active,
        id: &str,
        now: Timestamp,
    ) -> Result<(), FetchError> {
        let latest = inputs(frame, id, now)?;
        if latest.len() == self.inputs.len()
            && latest.iter().zip(&self.inputs).all(|(after, before)| {
                after.key == before.key
                    && after.user == before.user
                    && after.record.get() == before.record.get()
            })
        {
            Ok(())
        } else {
            Err(FetchError::Conflict)
        }
    }

    pub(crate) fn remember(self) {
        for (seat, observation) in self.fresh {
            *seat.listing.lock().unwrap() = Some(observation);
        }
    }
}

async fn read(
    rt: &Runtime,
    frame: &Active,
    input: &mut Input,
    renewals: Option<&Arc<Renewals>>,
) -> Result<Observation, Error> {
    let check = Check {
        generation: &frame.generation,
        key: &input.key,
        user: &input.user,
        model: None,
        test_off: false,
    };
    let mut ready = check.ready(rt)?;
    if ready.row.record.get() != input.record.get() {
        return Err(Error::Conflict);
    }
    input.project = Some(ready.project.clone());
    if !ready.token.live {
        let host = renewals.ok_or(Error::Unavailable)?;
        host.renew(input.key.clone(), ready.token.observed.clone())
            .await?;
        let after = check.ready(rt)?;
        if after.project != ready.project || !after.token.live {
            return Err(Error::Conflict);
        }
        input.record = after.row.record.clone();
        ready = after;
    }
    let models = metadata::list(rt, &ready).await?;
    if !check.unchanged(rt, &ready) {
        return Err(Error::Conflict);
    }
    if models.is_empty() {
        return Err(Error::Unavailable);
    }
    Ok(Observation {
        user: input.user.clone(),
        project: ready.project,
        models,
    })
}

pub(crate) async fn listing(
    rt: &Runtime,
    frame: &Active,
    id: &str,
    old: Option<&Live>,
    renewals: Option<&Arc<Renewals>>,
) -> Result<Listed, FetchError> {
    let now = rt.clock.now();
    let mut inputs = inputs(frame, id, now)?;
    let mut fresh = Vec::new();
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    let mut unknown = false;
    for input in &mut inputs {
        let seat = rt.google.seat(&input.key);
        let rows = match read(rt, frame, input, renewals).await {
            Ok(observation) => {
                let models = observation.models.clone();
                fresh.push((seat, observation));
                models
            }
            Err(Error::Conflict | Error::Revision | Error::Storage | Error::Recovery) => {
                return Err(FetchError::Conflict);
            }
            Err(_) => {
                let prior = seat.listing.lock().unwrap();
                let Some(observation) = prior.as_ref().filter(|o| {
                    o.user == input.user && input.project.as_deref() == Some(o.project.as_str())
                }) else {
                    unknown = true;
                    continue;
                };
                observation.models.clone()
            }
        };
        models.extend(rows.into_iter().filter(|m| seen.insert(m.id.clone())));
    }
    // The pooled cache persisted by older runs has no reliable per-seat
    // provenance. A failed seat without a prior observation could own a
    // model in that cache. Keep it until the pool can be rebuilt safely.
    if fresh.is_empty() || (unknown && old.is_some_and(|v| !v.models.is_empty())) {
        return Err(FetchError::Network);
    }
    Ok(Listed {
        live: Live {
            models,
            fetched_at: Some(now.to_string()),
            ..Live::default()
        },
        inputs,
        fresh,
    })
}

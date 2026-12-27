//! A parallel start can establish success, never blame. Only a single active
//! plugin in the diagnostic pass identifies an exit or blocked event loop.
use super::{
    host::{Launch, Limits},
    pipes::Session,
    *,
};
use tokio::time::{Instant, timeout_at};

#[derive(Default)]
struct Progress {
    active: BTreeMap<(usize, Phase), (Instant, bool)>,
    imported: Vec<bool>,
    expired: BTreeMap<usize, Phase>,
}

impl Progress {
    fn mark(
        &mut self,
        key: (usize, Phase),
        done: bool,
        init: &Init,
        budget: Duration,
    ) -> Result<(), Failure> {
        let (index, phase) = key;
        if index >= init.plugins.len() {
            return Err(Failure::Protocol);
        }
        if done {
            self.active.remove(&key).ok_or(Failure::Protocol)?;
            if phase == Phase::Import {
                self.imported[index] = true;
            }
        } else {
            if (init.serial || phase == Phase::Config) && !self.active.is_empty()
                || phase == Phase::Import && self.imported[index]
                || phase == Phase::Config && self.imported.contains(&false)
                || self.active.contains_key(&key)
            {
                return Err(Failure::Protocol);
            }
            self.active.insert(key, (Instant::now() + budget, false));
        }
        Ok(())
    }

    async fn receive(
        &mut self,
        s: &mut Session,
        id: Id,
        end: Instant,
        limits: Limits,
    ) -> Result<FromHost, Failure> {
        // No plugin is running between steps. A stalled bootstrap or missing
        // final frame must leave time for the diagnostic pass too.
        // Process creation and module bootstrap are not plugin execution.
        // Only a progress frame can start the per-plugin clock.
        let idle = Instant::now() + PLUGIN_TIMEOUT;
        loop {
            let now = Instant::now();
            if now >= end || (self.active.is_empty() && now >= idle) {
                return Err(Failure::Timeout);
            }
            let mut until = if self.active.is_empty() {
                end.min(idle)
            } else {
                end
            };
            for (&(index, phase), (deadline, sent)) in &mut self.active {
                if now >= *deadline {
                    if *sent {
                        return Err(Failure::Timeout);
                    }
                    self.expired.insert(index, phase);
                    *sent = true;
                    *deadline = now + limits.probe;
                    s.send(
                        ToHost::Expire {
                            v: Version::V1,
                            id,
                            index,
                            phase,
                        },
                        end.min(*deadline),
                    )
                    .await?;
                }
                until = until.min(*deadline);
            }
            if let Ok(frame) = timeout_at(until, s.recv()).await {
                return frame;
            }
        }
    }

    async fn run(
        &mut self,
        s: &mut Session,
        init: &Init,
        limits: Limits,
        end: Instant,
    ) -> Result<Vec<Outcome>, Failure> {
        let id = s.id()?;
        self.imported = vec![false; init.plugins.len()];
        s.send(
            ToHost::Init {
                v: Version::V1,
                id,
                params: init.clone(),
            },
            end,
        )
        .await?;
        loop {
            match self.receive(s, id, end, limits).await? {
                FromHost::Progress {
                    id: got,
                    index,
                    phase,
                    done,
                    ..
                } if got == id => self.mark((index, phase), done, init, limits.plugin)?,
                FromHost::Initialized {
                    id: got,
                    mut plugins,
                    ..
                } if got == id => {
                    if self.imported.contains(&false)
                        || !self.active.is_empty()
                        || plugins.len() != init.plugins.len()
                    {
                        return Err(Failure::Protocol);
                    }
                    for (i, (out, expected)) in plugins.iter_mut().zip(&init.plugins).enumerate() {
                        if out.spec != expected.spec || out.ok == out.reason.is_some() {
                            return Err(Failure::Protocol);
                        }
                        if let Some(phase) = self.expired.get(&i) {
                            out.ok = false;
                            out.reason = Some(format!("{phase:?} timed out"));
                        }
                        if let Some(reason) = &mut out.reason {
                            out.provides.clear();
                            *reason = diagnostic(reason);
                            (s.log)(&diagnostic(&format!("{}: {}", out.spec, reason)));
                        }
                    }
                    return Ok(plugins);
                }
                FromHost::Error {
                    id: got, reason, ..
                } if got == id => {
                    if let Some(why) = reason {
                        (s.log)(&diagnostic(&why));
                    }
                    return Err(Failure::Rejected);
                }
                other => s.event(other)?,
            }
        }
    }
}

pub(super) struct Running {
    pub session: Session,
    pub reports: Vec<Outcome>,
    pub started: Instant,
    pub successful_call: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

pub(super) async fn start(
    launch: &Launch,
    init: &Init,
    skip: &mut BTreeMap<usize, String>,
    closing: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<Running, Failure> {
    let end = Instant::now() + launch.limits.init;
    let mut attempt = init.clone();
    let mut indices: Vec<_> = (0..init.plugins.len())
        .filter(|i| !skip.contains_key(i))
        .collect();
    for pass in 0..3 {
        if Instant::now() >= end {
            return Err(Failure::Timeout);
        }
        attempt.serial = pass == 1;
        attempt.plugins = indices.iter().map(|&i| init.plugins[i].clone()).collect();
        let mut session = Session::spawn((launch.command)(), launch.log.clone())?;
        let mut progress = Progress::default();
        let result = tokio::select! {
            biased;
            _ = closing.changed() => Err(Failure::Stopped),
            result = progress.run(&mut session, &attempt, launch.limits, end) => result,
        };
        match result {
            Ok(mut reports) => {
                for (&index, reason) in skip.iter() {
                    reports.insert(
                        index,
                        Outcome {
                            spec: init.plugins[index].spec.clone(),
                            provides: vec![],
                            ok: false,
                            reason: Some(reason.clone()),
                        },
                    );
                }
                return Ok(Running {
                    session,
                    reports,
                    started: Instant::now(),
                    successful_call: Default::default(),
                });
            }
            Err(error) => {
                if error == Failure::Stopped {
                    session.stop(launch.limits).await?;
                    return Err(error);
                }
                session.reap().await?;
                if pass == 2 || error == Failure::Rejected {
                    return Err(error);
                }
                if pass == 1 {
                    let Some((&(position, phase), _)) = progress.active.first_key_value() else {
                        return Err(error);
                    };
                    let index = indices.remove(position);
                    let reason = format!("{phase:?}: {error}");
                    (launch.log)(&diagnostic(&format!(
                        "{}: {reason}",
                        init.plugins[index].spec
                    )));
                    skip.insert(index, reason);
                }
            }
        }
    }
    Err(Failure::Start)
}

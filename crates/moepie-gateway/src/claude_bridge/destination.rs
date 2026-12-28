use super::{
    Invocation, Mode, StartError,
    launch::{Launcher, Workspace},
    native::{Exchange, Fault, Source, drive_reply},
    sessions::{Saved, Shelf},
};
use moepie_core::{
    accounts::claude::{Claude, Purpose, Run},
    proc::Command,
};
use std::{sync::Arc, time::Duration};

pub(super) enum Destination {
    Native,
    #[cfg(windows)]
    Guest(Box<super::wsl::Guest>),
}

impl Destination {
    pub(super) async fn select(_launcher: &Launcher) -> Result<Self, Fault> {
        #[cfg(windows)]
        if let Some(guest) = _launcher.guest().await.map_err(|_| {
            Fault::Start(StartError::InteractiveUnavailable(
                "a trusted same-version Claude WSL helper is unavailable",
            ))
        })? {
            return Ok(Self::Guest(Box::new(guest)));
        }
        Ok(Self::Native)
    }

    pub(super) async fn admit(
        &self,
        accounts: &Claude,
        call: &Invocation,
    ) -> Result<Run, moepie_core::accounts::Error> {
        match self {
            Self::Native => accounts.prepare_run(&call.account, Purpose::Reply).await,
            #[cfg(windows)]
            Self::Guest(guest) => {
                accounts
                    .prepare_guest_reply(&call.account, guest.nonce())
                    .await
            }
        }
    }

    pub(super) fn prior(&self, shelf: &Shelf, call: &Invocation, run: &Run) -> Option<Arc<Saved>> {
        match self {
            Self::Native => shelf.find(call, run),
            #[cfg(windows)]
            Self::Guest(guest) => shelf.find_guest(call, run, guest.identity()),
        }
    }

    pub(super) fn helper<'a>(&'a self, launcher: &'a Launcher) -> &'a std::path::Path {
        match self {
            Self::Native => launcher.helper(),
            #[cfg(windows)]
            Self::Guest(guest) => guest.helper(),
        }
    }

    pub(super) async fn command(
        &mut self,
        launcher: &Launcher,
        work: &Workspace,
        exchange: &Exchange<'_>,
    ) -> Result<Command, Fault> {
        match self {
            Self::Native => launcher.command(work, exchange.call).map_err(Fault::Start),
            #[cfg(windows)]
            Self::Guest(guest) => {
                tokio::select! {
                    biased;
                    _ = exchange.cancel.wait() => return Err(Fault::Interrupted),
                    mapped = guest.map(work, exchange.run.directory()) => mapped?,
                }
                Ok(launcher.guest_command(guest.program(), work, exchange.call))
            }
        }
    }

    pub(super) async fn drive(
        &mut self,
        command: Command,
        _work: &Workspace,
        source: &mut Source,
        mut exchange: Exchange<'_>,
    ) -> Result<Vec<u8>, Fault> {
        match self {
            Self::Native => {
                let mut child = match command.spawn() {
                    Ok(child) => child,
                    Err(_) if exchange.call.mode == Mode::Interactive => {
                        return Err(Fault::Start(StartError::InteractiveUnavailable(
                            "could not start Claude Code in a pseudo-terminal",
                        )));
                    }
                    Err(error) => return Err(error.into()),
                };
                let result = drive_reply(&mut child, source, &mut exchange, false).await;
                child.stop_claude(Duration::from_secs(5)).await?;
                result
            }
            #[cfg(windows)]
            Self::Guest(guest) => {
                let launch = command.guest_launch(exchange.call.mode == Mode::Interactive)?;
                guest.preflight(&launch).map_err(Fault::Start)?;
                let bytes = moepie_core::proc::wsl_wire::encode(&launch)?;
                let cancel = exchange.cancel;
                if cancel.reason().is_some() {
                    return Err(Fault::Interrupted);
                }
                exchange.run.arm_guest().map_err(|_| Fault::Interrupted)?;
                _work.guest_owns_workspace(true);
                let started = tokio::select! {
                    biased;
                    _ = cancel.wait() => Err(Fault::Interrupted),
                    started = guest.start(&bytes) => started.map_err(Fault::from),
                };
                let result = match started {
                    Ok(()) => drive_reply(guest.child(), source, &mut exchange, true).await,
                    Err(error) => Err(error),
                };
                guest.stopped(_work).await?;
                result
            }
        }
    }
}

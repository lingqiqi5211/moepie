//! A synchronous snapshot can be requested from either the startup thread
//! or a blocking worker. No provider or login lock is held across child IO.
use super::{Cli, Error, Login, claude};
use crate::live::Frame;
use moepie_core::{
    accounts::{
        AccountKey, Library,
        claude::{Claude, ID, Location, View},
    },
    clock::{Clock, Timestamp},
    logins::{Ticket, proxy::Choice},
};
use std::sync::Arc;

pub(super) fn wait<T: Send>(
    future: impl Future<Output = Result<T, moepie_core::accounts::Error>> + Send,
) -> Result<T, Error> {
    std::thread::scope(|scope| {
        scope
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| Error::Unavailable)?;
                rt.block_on(future).map_err(Error::from)
            })
            .join()
            .map_err(|_| Error::Unavailable)?
    })
}

impl Login {
    pub(crate) fn new(home: Location, cli: Cli, clock: Arc<dyn Clock>) -> Result<Self, Error> {
        let library = Arc::new(Library::new(
            &cli.root,
            clock.clone(),
            vec![Arc::new(View::default())],
        )?);
        let accounts = Claude::new(library.clone(), home, clock)?;
        Ok(Self {
            accounts,
            cli,
            library,
        })
    }
    pub(crate) fn discover(&self) -> Result<Arc<View>, Error> {
        wait(self.accounts.discover())
    }
    pub(crate) fn ticket(
        &self,
        frame: &Frame,
        target: AccountKey,
        request: (Option<String>, Option<Choice>),
        now: Timestamp,
    ) -> Result<Ticket, Error> {
        let (revision, choice) = request;
        let generation = &frame.generation;
        if target.provider != ID
            || !frame.skipped.is_empty()
            || !claude::eligible(&generation.providers)
            || generation
                .settings
                .provider_off_until
                .get(ID)
                .is_some_and(|at| *at > now)
        {
            return Err(Error::Revision);
        }
        if frame.claude_virtual || generation.providers.get(ID).is_none() {
            if revision.is_some() || !target.id.is_empty() || choice.is_some() {
                return Err(Error::Missing);
            }
            return Ticket::add_claude(self.library.clone());
        }
        let p = generation.providers.get(ID).ok_or(Error::Missing)?;
        Ticket::begin(
            frame.accounts.clone().ok_or(Error::Storage)?,
            target,
            revision.unwrap_or_else(|| p.revision()),
            choice,
        )
    }
}

impl crate::signin::Activation for claude::Activation {
    fn activate(self: Box<Self>, key: &AccountKey) -> Result<(), Error> {
        wait((*self).activate(key))
    }
}

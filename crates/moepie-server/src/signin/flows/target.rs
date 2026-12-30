use super::*;
use moepie_core::accounts::{copilot, gemini};

impl SignIns {
    /// The management caller forwards the existing `AccountInput.host` for a
    /// Copilot target. An omitted host inherits the saved account's site.
    pub async fn start_with_host(
        &self,
        scope: Scope,
        revision: String,
        input: LoginInput,
        host: Option<String>,
    ) -> Result<AccountLogin, Error> {
        if scope.target.id.is_empty() {
            return Err(Error::Missing);
        }
        self.launch(scope, Some(revision), input, host).await
    }

    /// Local CLI entry for adding a subscription, including Copilot `--host`.
    pub async fn add_with_host(
        &self,
        scope: Scope,
        method: Option<Method>,
        host: Option<String>,
    ) -> Result<AccountLogin, Error> {
        if !scope.target.id.is_empty() {
            return Err(Error::Conflict);
        }
        let adapter = self
            .adapters
            .get(&scope.target.provider)
            .ok_or(Error::Unavailable)?;
        let method = method.unwrap_or_else(|| adapter.preferred()).into();
        self.launch(
            scope,
            None,
            LoginInput {
                method,
                proxy: None,
            },
            host,
        )
        .await
    }
}

impl Work {
    pub(super) fn prepare(
        runtime: Arc<Runtime>,
        adapter: Arc<dyn Adapter>,
        target: AccountKey,
        revision: Option<String>,
        (choice, host): (Option<LoginProxy>, Option<String>),
    ) -> Result<Self, Error> {
        runtime.reload().map_err(|_| Error::Storage)?;
        let frame = runtime.pin();
        let choice = choice.map(proxy);
        let (ticket, local, activation) = if let Some(codex) = adapter.local_codex() {
            let (ticket, local) =
                super::super::codex::prepare(&runtime, codex, target, revision, choice)?;
            (ticket, local, None)
        } else if target.provider == moepie_core::accounts::claude::ID
            && let Some(claude) = &runtime.claude
        {
            let ticket = claude.ticket(
                &frame,
                target.clone(),
                (revision, choice),
                runtime.clock.now(),
            )?;
            let activation = adapter.prepare_activation(&runtime.root, &target)?;
            (ticket, None, activation)
        } else if target.provider == moepie_core::accounts::antigravity::ID
            && let Some(agy) = &runtime.antigravity
        {
            (agy.ticket(&frame, target, revision, choice)?, None, None)
        } else if target.provider == copilot::ID {
            let ticket = super::super::copilot::ticket(&runtime, &frame, target, revision, choice)?;
            (ticket, None, None)
        } else if target.provider == gemini::ID {
            let ticket = super::super::gemini::ticket(&runtime, &frame, target, revision, choice)?;
            (ticket, None, None)
        } else {
            let library = frame.accounts.clone().ok_or(Error::Storage)?;
            let revision = match revision {
                Some(explicit) => explicit,
                None => frame
                    .generation
                    .providers
                    .get(&target.provider)
                    .ok_or(Error::Missing)?
                    .revision(),
            };
            let ticket = Ticket::begin(library, target.clone(), revision, choice)?;
            let activation = adapter.prepare_activation(&runtime.root, &target)?;
            (ticket, None, activation)
        };
        let adapter = adapter
            .for_attempt(&ticket, host.as_deref())?
            .unwrap_or(adapter);
        let net = Network::new(frame.connections.clients.clone(), ticket.route());
        Ok(Self {
            activation,
            local,
            ticket,
            net,
            adapter,
            runtime,
        })
    }
}

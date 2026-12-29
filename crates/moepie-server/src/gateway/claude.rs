use crate::{outbound::Clients, signin::child_proxy::ChildProxy};
use moepie_core::{
    accounts::claude::{ID, Run},
    logins::{Error, proxy::Route},
    proc::Command,
    providers::ProviderSettings,
};
use moepie_gateway::claude_bridge::{self, Proxy};
use std::{future::Future, pin::Pin, sync::Arc};

type Work<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub(super) struct PinnedProxy {
    pub clients: Arc<Clients>,
    pub provider: ProviderSettings,
    pub loopback: bool,
}

impl Proxy for PinnedProxy {
    fn resolve<'a>(
        &'a self,
        run: &'a Run,
    ) -> Work<'a, Result<Box<dyn claude_bridge::ChildProxy>, Error>> {
        Box::pin(async move {
            if self.provider.id != ID {
                return Err(Error::Conflict);
            }
            let route = Route::choose(&self.provider, Some(run.user()), None)?;
            let proxy = ChildProxy::resolve(
                &self.clients,
                &claude_bridge::endpoint(),
                &route,
                self.loopback,
            )
            .await?;
            Ok(Box::new(proxy) as Box<dyn claude_bridge::ChildProxy>)
        })
    }
}

impl claude_bridge::ChildProxy for ChildProxy {
    fn apply(&self, command: Command) -> Command {
        ChildProxy::apply(self, command)
    }

    fn close(self: Box<Self>) -> Work<'static, ()> {
        Box::pin(ChildProxy::close(*self))
    }
}

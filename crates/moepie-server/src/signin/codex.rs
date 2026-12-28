//! The built-in ChatGPT sign-in adapter. Only tests may replace the issuer,
//! and then only with a literal IPv4 loopback socket.
mod oauth;
mod refresh;
use super::*;
use crate::live::Runtime;
use moepie_core::{
    accounts::{
        AccountKey, Library, SavedLogin, StoredSource,
        codex::{self, Auth, Codex, ID, Pending},
    },
    clock::Clock,
    logins::{Connection, Naming, Secret, Ticket, nonce, proxy::Choice},
};
use moepie_protocol::vendor::CODEX_ISSUER;
pub use refresh::Reason;
pub(crate) use refresh::{RoutePolicy, RouteScope};
use serde_json::{Value, json};
use std::net::{Ipv4Addr, SocketAddr};

pub struct ChatGpt {
    local: Codex,
    clock: Arc<dyn Clock>,
    issuer: String,
    port: u16,
}
impl ChatGpt {
    fn new(local: Codex, clock: Arc<dyn Clock>) -> Self {
        Self {
            local,
            clock,
            issuer: CODEX_ISSUER.into(),
            port: 1455,
        }
    }
    #[doc(hidden)]
    pub fn fixture(
        local: Codex,
        clock: Arc<dyn Clock>,
        addr: SocketAddr,
        port: u16,
    ) -> Result<Self, Error> {
        if addr.ip() != Ipv4Addr::LOCALHOST
            || [0, 3425, 3430].contains(&addr.port())
            || [0, 1455, 3425, 3430].contains(&port)
        {
            return Err(Error::Unavailable);
        }
        Ok(Self {
            local,
            clock,
            issuer: format!("http://{addr}"),
            port,
        })
    }
    fn redirect(&self) -> String {
        format!("http://localhost:{}/auth/callback", self.port)
    }
    pub fn sign_ins(self: &Arc<Self>, runtime: Arc<Runtime>) -> SignIns {
        SignIns::new(
            runtime,
            [(ID.into(), self.clone() as Arc<dyn Adapter>)].into(),
        )
    }
}
pub(super) fn register(registry: &mut Registry, runtime: &Runtime) {
    if let Some(local) = runtime.codex.clone() {
        let adapter = ChatGpt::new(local, runtime.clock.clone());
        let adapter = if let Some(addr) = runtime.codex_fixture {
            ChatGpt::fixture(adapter.local, adapter.clock, addr.into(), addr.port())
                .expect("isolated OAuth fixture")
        } else {
            adapter
        };
        let adapter = Arc::new(adapter);
        registry.register(ID, adapter.clone(), Some(adapter));
    }
}
type Start = (Ticket, Option<Pending>);
pub(super) fn prepare(
    runtime: &Runtime,
    local: &Codex,
    target: AccountKey,
    revision: Option<String>,
    choice: Option<Choice>,
) -> Result<Start, Error> {
    let frame = runtime.pin();
    let generation = &frame.generation;
    let now = runtime.clock.now();
    if target.provider != ID
        || !frame.skipped.is_empty()
        || !codex::eligible(&generation.providers)
        || generation
            .settings
            .provider_off_until
            .get(ID)
            .is_some_and(|at| *at > now)
    {
        return Err(Error::Revision);
    }
    let ticket = if frame.codex_virtual || generation.providers.get(ID).is_none() {
        if revision.is_some() || !target.id.is_empty() || choice.is_some() {
            return Err(Error::Missing);
        }
        Ticket::add_codex(Arc::new(Library::new(
            &runtime.root,
            runtime.clock.clone(),
            vec![Arc::new(StoredSource(ID.into()))],
        )?))?
    } else {
        let p = generation.providers.get(ID).ok_or(Error::Missing)?;
        Ticket::begin(
            frame.accounts.clone().ok_or(Error::Storage)?,
            target,
            revision.unwrap_or_else(|| p.revision()),
            choice,
        )?
    };
    Ok((ticket, Some(local.begin(&runtime.root, now)?)))
}
impl Adapter for ChatGpt {
    fn preferred(&self) -> Method {
        Method::Browser
    }
    fn local_codex(&self) -> Option<&Codex> {
        Some(&self.local)
    }
    fn begin<'a>(
        &'a self,
        net: &'a Network,
        method: Method,
        state: &'a str,
    ) -> Operation<'a, Challenge> {
        Box::pin(async move {
            match method {
                Method::Browser => self.browser(state),
                Method::Device => self.device(net).await,
            }
        })
    }
    fn exchange<'a>(
        &'a self,
        net: &'a Network,
        grant: Grant<'a>,
        verifier: Option<&'a Secret>,
    ) -> Operation<'a, Poll> {
        Box::pin(async move {
            match grant {
                Grant::Code(code) => {
                    let verifier = std::str::from_utf8(&verifier.ok_or(Error::Callback)?.0)
                        .map_err(|_| Error::Callback)?;
                    self.exchange_code(net, code, verifier, &self.redirect())
                        .await
                }
                Grant::Device(poll) => self.poll(net, poll).await,
            }
        })
    }
    fn identify<'a>(&'a self, _: &'a Network, token: Secret) -> Operation<'a, Connection> {
        Box::pin(async move {
            let now = self.clock.now();
            let reply = serde_json::from_slice(&token.0).map_err(|_| Error::Refused)?;
            Auth::from_reply(reply, now)?.connection(now)
        })
    }
    fn seat(&self, row: &SavedLogin) -> Result<String, Error> {
        codex::saved_seat(row)
    }
    fn naming(&self) -> Option<Naming> {
        Some(codex::naming)
    }
}

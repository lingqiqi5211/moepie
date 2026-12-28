use super::*;
use crate::{
    claude_bridge::{self, Attempt},
    prepare::{self, Delivery, Prepared},
    send::Backend,
    translate::Tools,
};
use axum::body::Bytes;
use moepie_core::{
    accounts::{AccountKey, claude::ID},
    providers::{Model, Provider},
};
use moepie_protocol::{quirks::Rules, request, textcalls::Names};

impl Request {
    fn claude_host(&self, c: &Candidate) -> Option<&Arc<dyn claude_bridge::Host>> {
        if c.provider.id != ID
            || !matches!(&c.credential, Credential::Account { agent, .. } if agent == ID)
            || c.provider.is_remote()
            || crate::live::claude_switch_only(&c.provider)
            || self.frame.claude_proxy.is_none()
        {
            return None;
        }
        self.g
            .services()
            .claude
            .as_ref()
            .filter(|host| host.available())
    }

    pub(super) fn claude_provider(&self, c: &Candidate) -> Option<Provider> {
        self.claude_host(c)?;
        Some(Provider::account(
            &c.provider,
            self.frame.signatures.clone(),
        ))
    }

    pub(super) fn claude_attempt(
        &self,
        c: &Candidate,
        model: &str,
        stream: bool,
    ) -> Option<Attempt> {
        let Credential::Account { id, user, .. } = &c.credential else {
            return None;
        };
        let host = self.claude_host(c)?;
        let proxy = self.frame.claude_proxy.as_ref()?;
        Some(Attempt {
            host: host.clone(),
            account: AccountKey {
                provider: ID.into(),
                id: id.clone(),
            },
            user: user.clone(),
            model: model.into(),
            session: self.session.key(&self.row.caller_key_id, &c.row.key),
            proxy: proxy.clone(),
            stream,
        })
    }

    pub(super) fn prepare_claude<'a>(
        &self,
        model: &'a Model,
        ask: &Ask<'_>,
        c: &Candidate,
        pending: Option<Pending>,
        attempt: Attempt,
    ) -> Result<Prepared<'a>, Box<Response>> {
        let dest = Protocol::Messages;
        let opts = self.wire_options(c);
        let bad = || {
            Box::new(crate::failure(
                StatusCode::BAD_REQUEST,
                "invalid Claude input",
                ask.protocol,
            ))
        };
        let rules = Rules::new("", "", &model.upstream);
        let (body, tools) = if ask.protocol == dest {
            let body = prepare::native(ask, &model.upstream, &opts);
            request::parse(dest, &body).map_err(|_| bad())?;
            let names = Names::native(dest, &body);
            (body, Tools::Native(names))
        } else {
            let mut ir = opts
                .translated_input(ask.protocol, dest, ask.body)
                .map_err(|_| bad())?;
            moepie_protocol::gemini::restore(&mut ir, |key| {
                self.frame.signatures.as_ref()?.load(key)
            });
            let body = request::encode_for(&ir, dest, rules);
            (body, Tools::Cross(Names::from_tools(&ir.tools), ir.aliases))
        };
        let url = claude_bridge::endpoint();
        let mut encoding = prepare::Encoding::account(&self.g, c, dest, &model.upstream, &url);
        encoding.translated = matches!(tools, Tools::Cross(..));
        Ok(Prepared {
            encoding,
            backend: Backend::Claude(attempt),
            body: Bytes::from(body),
            delta: None,
            delivery: Delivery {
                provider: &model.provider,
                dest,
                tools,
                repairs: Default::default(),
                zen_free: None,
                recall: None,
                pending,
            },
        })
    }
}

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
use moepie_protocol::{
    ir::{Content, Part},
    quirks::Rules,
    request,
    textcalls::Names,
};

const CLIENT_CACHE: &str = "x-magpie-cache-marks";

impl Request {
    pub(super) fn claude_host(&self, c: &Candidate) -> Option<&Arc<dyn claude_bridge::Host>> {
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
            mode: claude_bridge::Mode::configured(self.frame.generation.settings.claude_print_mode),
            account: AccountKey {
                provider: ID.into(),
                id: id.clone(),
            },
            user: user.clone(),
            model: model.into(),
            session: self.session.key(&self.row.caller_key_id, &c.row.key),
            generation: self.frame.generation.serial,
            runs_most: self.frame.generation.settings.claude_runs_most,
            proxy: proxy.clone(),
            tool_result_ids: Vec::new(),
            stream,
        })
    }

    pub(super) fn prepare_claude<'a>(
        &self,
        model: &'a Model,
        lane: super::passing::Lane<'_>,
        pending: Option<Pending>,
        mut attempt: Attempt,
    ) -> Result<Prepared<'a>, Box<Response>> {
        let super::passing::Lane { c, ask } = lane;
        let dest = Protocol::Messages;
        if attempt.mode == claude_bridge::Mode::Interactive
            && let Some(why) = interactive_requirement(&self.ir, ask)
        {
            return Err(Box::new(crate::failure(
                StatusCode::BAD_REQUEST,
                why,
                ask.protocol,
            )));
        }
        // The codec may turn a detached result into user text or supply a
        // missing result. Keep the caller's explicit IDs before either repair.
        attempt.tool_result_ids = claude_bridge::tool_result_ids(ask.protocol, ask.body);
        let opts = self.wire_options(c);
        let bad = || {
            Box::new(crate::failure(
                StatusCode::BAD_REQUEST,
                "invalid Claude input",
                ask.protocol,
            ))
        };
        let rules = Rules::new("", "", &model.upstream);
        // Only the local MCP channel can authorize a Claude Code tool call.
        // Keep written forms as text even after translation to another client protocol.
        let names = Names::default();
        let (body, tools) = if ask.protocol == dest {
            let body = prepare::native(ask, &model.upstream, &opts);
            request::parse(dest, &body).map_err(|_| bad())?;
            (body, Tools::Native(names))
        } else {
            let mut ir = opts
                .translated_input(ask.protocol, dest, ask.body)
                .map_err(|_| bad())?;
            moepie_protocol::gemini::restore(&mut ir, |key| {
                self.frame.signatures.as_ref()?.load(key)
            });
            let body = request::encode_for(&ir, dest, rules);
            (body, Tools::Cross(names, ir.aliases))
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

fn interactive_requirement(ir: &ir::Request, ask: &Ask<'_>) -> Option<&'static str> {
    let parts = ir
        .instructions
        .iter()
        .chain(ir.turns.iter().flat_map(|turn| &turn.parts));
    if parts.clone().any(|part| part_matches(part, &|part| {
        matches!(&part.content, Content::Image { url, .. } if !url.starts_with("data:"))
    })) {
        return Some("Claude Code interactive mode cannot use images supplied by URL");
    }
    if ir.format.is_some() {
        return Some("Claude Code interactive mode cannot enforce this structured output format");
    }
    if ask.protocol == Protocol::Messages
        && ask.headers.get(CLIENT_CACHE).is_some_and(|v| v == "client")
        && (parts
            .clone()
            .any(|part| part_matches(part, &|part| part.cache.is_some()))
            || ir.tools.iter().any(|tool| tool.cache.is_some())
            || has_top_level_cache(ask.body))
    {
        return Some(
            "Claude Code interactive mode cannot preserve the requested client cache marks",
        );
    }
    None
}

fn part_matches(part: &Part, check: &impl Fn(&Part) -> bool) -> bool {
    check(part)
        || matches!(&part.content, Content::Result { parts, .. }
            if parts.iter().any(|part| part_matches(part, check)))
}

fn has_top_level_cache(body: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Fields<'a> {
        #[serde(borrow)]
        cache_control: Option<&'a serde_json::value::RawValue>,
    }
    serde_json::from_slice::<Fields<'_>>(body).is_ok_and(|v| v.cache_control.is_some())
}

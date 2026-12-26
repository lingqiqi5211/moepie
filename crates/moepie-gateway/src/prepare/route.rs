//! A snapshot belongs to this model, credential and outbound API only.
use super::*;
use crate::{
    plan::{Candidate, Credential},
    retry::{self, Fact, Route, RouteRequest},
};
use moepie_protocol::vendor::Vendor;
use serde_json::value::RawValue;
use std::collections::BTreeMap;

pub(crate) fn route(c: &Candidate, wire: Protocol) -> Route<'_> {
    Route {
        provider: &c.provider.id,
        model: &c.row.member.model,
        wire,
        key_id: matches!(c.credential, Credential::Key(_)).then_some(&c.row.key),
        account: match &c.credential {
            Credential::Account { id, .. } => Some(id),
            _ => None,
        },
    }
}

// Login failures and Responses thread updates follow the credential even
// when the host supplies an HTTP endpoint. Wire quirks still use its URL.
fn vendor_for(c: &Candidate, url: &reqwest::Url) -> Vendor {
    if let Credential::Account { agent, .. } = &c.credential {
        match agent.as_str() {
            "claude" => return Vendor::Claude,
            "copilot" => return Vendor::Copilot,
            "workbuddy" => return Vendor::WorkBuddy,
            "grok" => return Vendor::Grok,
            "codex" => return Vendor::Codex,
            "gemini" => return Vendor::Gemini,
            "antigravity" => return Vendor::Antigravity,
            _ => (),
        }
    }
    Vendor::from_host(url.host_str().unwrap_or_default())
}

pub(super) fn snapshot<'a>(
    g: &Gateway,
    model: &'a Model,
    ask: &Ask<'_>,
    opts: &Options<'_>,
) -> Option<(Endpoint<'a>, Encoding<'a>)> {
    let now = g.services().clock.now().as_millisecond();
    let table = g.listener.retry.lock().unwrap();
    let usable = |wire| {
        let facts = table.known(route(opts.candidate, wire), now);
        !facts
            .iter()
            .any(|f| matches!(f, Fact::Endpoint | Fact::NoChannel))
    };
    let e = endpoint(model, ask, usable).or_else(|| {
        // Concurrent refusals can mark every API. Retry the user's choice,
        // otherwise the first configured API in the provider's own order.
        let p = &model.provider;
        let first = opts
            .preferred_api
            .or(p.chat.as_ref().map(|_| Protocol::Chat))
            .or(p.responses.as_ref().map(|_| Protocol::Responses))
            .or(p.anthropic.as_ref().map(|_| Protocol::Messages))
            .or(p.gemini.as_ref().map(|_| Protocol::Gemini))?;
        endpoint(model, ask, |wire| wire == first)
    })?;
    let alternate = select(model, ask.protocol, |wire| wire != e.dest && usable(wire)).is_some();
    let known = table.known(route(opts.candidate, e.dest), now);
    let zen = e.rules.is_zen_free(e.url.path(), opts.zen.zero_cost);
    let encoding = Encoding {
        chat: ChatShape(
            (zen && e.dest == Protocol::Chat)
                .then(|| moepie_protocol::quirks::zen_free::output_limit(opts.zen.output_limit)),
        ),
        rules: e.rules,
        known,
        alternate,
        ir: None,
        before_adaptive: None,
        filled: None,
        translated: false,
        // Zen's encoder owns its output policy, including Chat's final cap.
        output: if zen { 0 } else { opts.output },
        vendor: vendor_for(opts.candidate, e.url),
    };
    Some((e, encoding))
}

pub(crate) struct Encoding<'a> {
    pub chat: ChatShape,
    pub rules: Rules<'a>,
    pub vendor: Vendor,
    pub known: Vec<Fact>,
    pub alternate: bool,
    pub ir: Option<RouteRequest>,
    pub before_adaptive: Option<Vec<u8>>,
    pub filled: Option<&'static str>,
    pub translated: bool,
    output: u64,
}

// Inspect only the top-level keys, never materialize the history to find a fill.
fn output_field(body: &[u8]) -> Option<&'static str> {
    let map: BTreeMap<String, &RawValue> = serde_json::from_slice(body).ok()?;
    ["max_tokens", "max_completion_tokens", "max_output_tokens"]
        .into_iter()
        .find(|k| map.contains_key(*k))
}
impl<'a> Encoding<'a> {
    /// Account adapters own a single fixed API and their own output policy.
    pub(crate) fn account(
        g: &Gateway,
        c: &Candidate,
        dest: Protocol,
        model: &'a str,
        url: &reqwest::Url,
    ) -> Self {
        let now = g.services().clock.now().as_millisecond();
        // Fixed adapters share the HTTP path's credential identity, but
        // do not apply endpoint-specific rewrites to their signed bodies.
        Self {
            chat: ChatShape(None),
            rules: Rules::new("", "", model),
            vendor: vendor_for(c, url),
            known: g.listener.retry.lock().unwrap().known(route(c, dest), now),
            alternate: false,
            ir: None,
            before_adaptive: None,
            filled: None,
            translated: false,
            output: 0,
        }
    }
    pub fn normalize(
        &mut self,
        wire: Protocol,
        payload: Vec<u8>,
        opts: &Options<'_>,
        provider: &Provider,
    ) -> Vec<u8> {
        let payload = if wire == Protocol::Chat && (!self.translated || self.rules.gemini_chat()) {
            self.rules
                .signatures(payload, |key| provider.signatures.as_ref()?.load(key))
        } else {
            payload
        };
        self.before_adaptive = (wire == Protocol::Messages
            && payload.windows(10).any(|s| s == b"\"thinking\""))
        .then(|| payload.clone());
        let can_fill = self.output > 0
            && matches!(wire, Protocol::Chat | Protocol::Responses)
            && (self.translated || self.rules.is_deepseek_api())
            && output_field(&payload).is_none();
        let output = (self.output > 0 && !(can_fill && self.known.contains(&Fact::Filled)))
            .then_some(self.output);
        let body = self.rules.body(
            wire,
            payload,
            moepie_protocol::quirks::Options {
                output,
                translated: self.translated,
                pin_upstream: opts.candidate.provider.options.pin_upstream,
                ..Default::default()
            },
        );
        self.filled = if can_fill { output_field(&body) } else { None };
        body
    }
    pub(super) fn finish(&self, body: Vec<u8>, recall: Option<&crate::recall::Tap>) -> Vec<u8> {
        let restored = match recall {
            Some(tap) => tap.restore(body, tokio::time::Instant::now()),
            None => body,
        };
        self.chat.apply(restored)
    }
    pub fn encode_again(
        &mut self,
        delivery: &Delivery<'_>,
        opts: &Options<'_>,
        client: Protocol,
    ) -> Option<Vec<u8>> {
        let wire = delivery.dest;
        let ir = &self.ir.as_ref()?.0;
        let payload = request::encode_for(ir, wire, self.rules);
        let body = self.normalize(wire, payload, opts, delivery.provider);
        Some(self.finish(opts.extra(body, client).ok()?, delivery.recall.as_ref()))
    }
    pub(super) fn before_translation(
        &mut self,
        ir: moepie_protocol::ir::Request,
    ) -> moepie_protocol::ir::Request {
        self.translated = true;
        let mut req = RouteRequest(ir);
        if self.known.contains(&Fact::Forced) {
            retry::unforce(&mut req);
        }
        req.0
    }
    pub(super) fn translate(
        &mut self,
        mut ir: moepie_protocol::ir::Request,
        dest: Protocol,
        vertex: bool,
    ) -> (Vec<u8>, Tools) {
        let bytes = request::encode_for(&ir, dest, self.rules);
        let tools = Tools::Cross(
            Names::from_tools(&ir.tools),
            std::mem::take(&mut ir.aliases),
        );
        if vertex || ir.choice.is_some() {
            self.ir = Some(RouteRequest(ir));
        }
        (bytes, tools)
    }
}

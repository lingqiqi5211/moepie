//! A single refresh. No state is published until every page of at least one
//! list has been read. Save the source of each model for partial outages.
use super::{
    Discovery, Live, Metadata, Model, merge,
    overrides::protocols,
    page::Format,
    transport::{FetchError, Fetcher, Request, url},
};
use crate::providers::Protocol::{Gemini, Messages, Responses};
use crate::providers::{Conversation, ProviderKey, ProviderSettings};
use jiff::Timestamp;
use moepie_protocol::vendor::Vendor;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Default)]
pub struct Refresh {
    pub live: Live,
    pub learned_auth: Option<String>,
    pub added_version: Option<String>,
    pub failures: Vec<FetchError>,
}
type Parts = BTreeMap<String, Vec<String>>;
#[derive(Default)]
struct Union {
    rows: Vec<Model>,
    positions: HashMap<String, usize>,
}
impl Union {
    fn add(&mut self, mut m: Model, key: Option<&str>) {
        let i = if let Some(&i) = self.positions.get(&m.id) {
            let first = &mut self.rows[i];
            first.images &= m.images;
            first.image_input = match (first.image_input, m.image_input) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            };
            i
        } else {
            let i = self.rows.len();
            self.positions.insert(m.id.clone(), i);
            m.keys.clear();
            self.rows.push(m);
            i
        };
        if let Some(k) = key
            && !self.rows[i].keys.iter().any(|id| id == k)
        {
            self.rows[i].keys.push(k.into());
        }
    }
}
fn vendor(base: &str) -> Vendor {
    url(base)
        .ok()
        .and_then(|u| u.host_str().map(Vendor::from_host))
        .unwrap_or_default()
}
fn versioned(base: &str) -> bool {
    url(base).ok().is_some_and(|u| {
        u.path()
            .split('/')
            .any(|s| matches!(s.as_bytes(), [b'v' | b'V', b'0'..=b'9', ..]))
    })
}
fn candidates(base: &str, anthropic: bool) -> Vec<String> {
    let mut out = vec![format!("{base}/models")];
    if anthropic || !versioned(base) {
        let mut root = base;
        for suffix in [
            "/anthropic",
            "/apps/anthropic",
            "/api/anthropic",
            "/v1",
            "/api",
            "/api/v1",
        ] {
            root = root.strip_suffix(suffix).unwrap_or(root);
        }
        for s in [
            format!("{base}/v1/models"),
            format!("{root}/v1/models"),
            format!("{root}/models"),
        ] {
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out
}
fn request<'a>(
    p: &'a ProviderSettings,
    k: Option<&'a ProviderKey>,
) -> Result<Request<'a>, FetchError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| FetchError::Invalid)?;
    let session = if p.is_remote() {
        format!("magpie-{:012x}", u128::from_be_bytes(bytes) >> 80)
    } else {
        format!("{:032x}", u128::from_be_bytes(bytes))
    };
    let mut extra = p.request_headers(Conversation {
        session: &session,
        ..Default::default()
    });
    if super::vendor::opencode(p).is_some()
        && !extra
            .keys()
            .any(|k| k.eq_ignore_ascii_case("x-opencode-session"))
    {
        for (name, value) in [
            ("x-opencode-session", session.as_str()),
            ("x-opencode-session-id", &session),
            ("x-opencode-client", "cli"),
        ] {
            if !extra.keys().any(|k| k.eq_ignore_ascii_case(name)) {
                extra.insert(name.into(), value.into());
            }
        }
    }
    Ok(Request {
        secret: k
            .map(ProviderKey::secret)
            .or_else(|| p.anonymous_fallback())
            .unwrap_or_default(),
        proxy: k.map_or(p.proxy.as_deref(), |k| p.proxy_for(k)),
        tls: p.tls_policy(),
        extra,
        only: p.auth_header.clone().unwrap_or_default(),
        learned: None,
        learn: p
            .endpoints
            .anthropic
            .as_deref()
            .is_some_and(|b| vendor(b) != Vendor::Anthropic)
            && !matches!(p.preset.as_deref(), Some("bedrock" | "azure")),
    })
}
struct Attempt<'a> {
    provider: &'a ProviderSettings,
    settings: &'a Discovery,
    old: &'a Live,
    key: &'a str,
    parts: Parts,
    answered: HashSet<String>,
    failures: Vec<FetchError>,
    version: Option<String>,
}
impl Attempt<'_> {
    fn save(&mut self, base: &str, ms: &[Model]) {
        self.answered.insert(base.into());
        self.parts
            .insert(base.into(), ms.iter().map(|m| m.id.clone()).collect());
    }
    fn keep(&mut self, base: &str, out: &mut Union) {
        if let Some(parts) = self.old.sides.get(self.key) {
            let Some(ids) = parts.get(base) else { return };
            let ids: HashSet<_> = ids.iter().collect();
            for m in self.old.models.iter().filter(|m| ids.contains(&m.id)) {
                out.add(m.clone(), None);
            }
            self.parts.insert(base.into(), parts[base].clone());
        } else if self.old.sides.is_empty() {
            for m in &self.old.models {
                if !out.positions.contains_key(&m.id)
                    && (m.keys.is_empty() || m.keys.iter().any(|k| k == self.key))
                {
                    out.add(m.clone(), None);
                }
            }
        }
    }
}
impl Refresh {
    fn retain_unavailable(
        &mut self,
        old: &Live,
        answered: &HashMap<&str, HashSet<String>>,
        unavailable: Vec<&str>,
    ) {
        // A failed key keeps its rows for this round. An endpoint which
        // answered for another former owner can still retire an association.
        if !unavailable.is_empty() {
            let mut retained = Vec::new();
            let owners: HashMap<_, _> = old.models.iter().map(|m| (&m.id, &m.keys)).collect();
            let mut current: HashMap<&String, HashSet<&String>> = HashMap::new();
            for kid in answered.keys() {
                for (base, ids) in &self.live.sides[*kid] {
                    current.entry(base).or_default().extend(ids);
                }
            }
            for kid in unavailable {
                let mut parts = old.sides[kid].clone();
                for (base, ids) in &mut parts {
                    ids.retain(|id| {
                        current.get(base).is_some_and(|rows| rows.contains(id))
                            || !owners.get(id).is_some_and(|keys| {
                                keys.iter().any(|k| {
                                    answered
                                        .get(k.as_str())
                                        .is_some_and(|bases| bases.contains(base))
                                })
                            })
                    });
                }
                retained.push((kid.to_owned(), parts));
            }
            self.live.sides.extend(retained);
        }
    }
}
impl Fetcher<'_> {
    /// Returns fresh data or an error. Callers keep their old generation on
    /// any error, including zero usable rows and an interrupted later page.
    pub async fn fetch(
        &self,
        p: &ProviderSettings,
        db: &Metadata,
        old: Option<&Live>,
        now: Timestamp,
    ) -> Result<Refresh, FetchError> {
        let d = Discovery::read(p).map_err(|_| FetchError::Invalid)?;
        let mut result = Refresh::default();
        let empty = Live::default();
        let old = old.unwrap_or(&empty);
        let mut keys: Vec<_> = p.enabled_keys(now).map(Some).collect();
        if keys.is_empty() {
            if !p.keys.is_empty() {
                return Err(FetchError::Denied);
            }
            keys.push(None);
        }
        let keyed = keys.len() > 1 || p.plans_mixed(now);
        let mut union = Union::default();
        let mut success = false;
        let mut unavailable = Vec::new();
        let mut answered: HashMap<&str, HashSet<String>> = HashMap::new();
        let mut view = p.clone();
        view.keys.clear();
        for key in keys {
            let kid = key.map_or("", |k| k.id.as_str());
            let membership = keyed.then_some(kid);
            view.endpoints = key.map_or_else(|| p.endpoints.clone(), |k| p.endpoints_for(k));
            let mut attempt = Attempt {
                provider: &view,
                settings: &d,
                old,
                key: kid,
                parts: Parts::new(),
                answered: HashSet::new(),
                failures: vec![],
                version: None,
            };
            let mut req = request(&view, key)?;
            // The key narrows protocol discovery, not the provider's original
            // HTTPS origins. An explicit list URL cannot grant a new origin.
            if !d.models_url.trim().is_empty() {
                req.tls = p.tls_policy();
            }
            let ms = if merge::static_plan(&view, &d) && !merge::decisions_only(&view) {
                Ok(merge::plan_models(&view, db, vec![]))
            } else {
                result.live.asked.push(kid.into());
                self.one(&mut attempt, &mut req)
                    .await
                    .map(|ms| merge::plan_models(&view, db, ms))
            };
            match ms {
                Ok(rows) if !rows.is_empty() => {
                    success = true;
                    if result.learned_auth.is_none() {
                        result.learned_auth = req.learned;
                    }
                    if result.added_version.is_none()
                        && key.is_none_or(|k| p.key_region(k).is_none())
                    {
                        result.added_version = attempt.version;
                    }
                    result.failures.extend(attempt.failures);
                    if keyed {
                        answered.insert(kid, attempt.answered);
                    }
                    result.live.sides.insert(kid.into(), attempt.parts);
                    for m in rows {
                        union.add(m, membership);
                    }
                }
                bad => {
                    result.failures.push(bad.err().unwrap_or(FetchError::Empty));
                    if old.sides.contains_key(kid) {
                        unavailable.push(kid);
                    }
                    for m in &old.models {
                        if m.keys.iter().any(|k| k == kid)
                            || m.keys.is_empty() && old.sides.contains_key(kid)
                        {
                            union.add(m.clone(), membership);
                        }
                    }
                }
            }
        }
        if !success || union.rows.is_empty() {
            return Err(result.failures.pop().unwrap_or(FetchError::Empty));
        }
        result.retain_unavailable(old, &answered, unavailable);
        self.fetch_decisions(p, old, now, &mut result).await?;
        result.live.models = union.rows;
        result.live.fetched_at = Some(now.to_string());
        Ok(result)
    }
    async fn fetch_decisions(
        &self,
        p: &ProviderSettings,
        old: &Live,
        now: Timestamp,
        result: &mut Refresh,
    ) -> Result<(), FetchError> {
        if !merge::decisions_only(p)
            && let Some(base) = p.decision_base()
            && let Some(service) = super::local::Service::of(p)
        {
            let req = request(p, p.enabled_keys(now).next())?;
            result.live.decisions = service.fetch(self, base, &req).await.unwrap_or_else(|e| {
                result.failures.push(e);
                old.decisions.clone()
            });
        } else if !merge::decisions_only(p)
            && super::decision::router(p)
            && let Some(base) = p.decision_base()
        {
            let at = format!(
                "{}/models?output_modalities=decisions",
                base.trim_end_matches('/')
            );
            let mut req = request(p, p.enabled_keys(now).next())?;
            result.live.decisions = match self.pages(&mut req, &at, false, Format::Decisions).await
            {
                Ok(ms) => ms,
                Err(e) => {
                    result.failures.push(e);
                    old.decisions.clone()
                }
            };
        }
        Ok(())
    }
    async fn one(
        &self,
        a: &mut Attempt<'_>,
        req: &mut Request<'_>,
    ) -> Result<Vec<Model>, FetchError> {
        let p = a.provider;
        let explicit = a.settings.models_url.trim();
        let ep = &p.endpoints;
        let chat = ep
            .chat
            .as_deref()
            .or(ep.responses.as_deref())
            .unwrap_or_default()
            .trim_end_matches('/');
        if p.is_remote() {
            let at = if explicit.is_empty() {
                format!("{chat}/models")
            } else {
                explicit.to_owned()
            };
            p.check_remote(&url(&at)?)?;
            let rows = self.pages(req, &at, false, Format::Remote).await?;
            a.save(&at, &rows);
            return Ok(rows);
        }
        if !explicit.is_empty() {
            let format = if merge::decisions_only(p) {
                Format::Decisions
            } else {
                Format::Standard
            };
            let rows = self
                .pages(
                    req,
                    explicit,
                    chat.is_empty() && format == Format::Standard,
                    format,
                )
                .await?;
            a.save(explicit, &rows);
            return Ok(rows);
        }
        if merge::decisions_only(p) {
            let decide = p
                .decide
                .as_deref()
                .ok_or(FetchError::Invalid)?
                .trim_end_matches('/');
            let suffix = if vendor(decide) == Vendor::OpenRouter {
                "?output_modalities=decisions"
            } else {
                ""
            };
            let format = if suffix.is_empty() {
                Format::Jev
            } else {
                Format::Decisions
            };
            return self
                .pages(req, &format!("{decide}/models{suffix}"), false, format)
                .await;
        }
        if !chat.is_empty()
            && let Some(result) = self.preset_models(req, chat, p.preset.as_deref()).await
        {
            return result;
        }
        let mut out = self.protocol_models(a, req).await?;
        if vendor(chat) == Vendor::AiHubMix
            && let Ok(rows) = self
                .pages(
                    req,
                    "https://aihubmix.com/api/v1/models",
                    false,
                    Format::Public,
                )
                .await
        {
            for m in rows {
                if !out.positions.contains_key(&m.id) {
                    out.add(m, None);
                }
            }
        }
        Ok(out.rows)
    }
    async fn preset_models(
        &self,
        req: &mut Request<'_>,
        chat: &str,
        preset: Option<&str>,
    ) -> Option<Result<Vec<Model>, FetchError>> {
        match preset {
            Some("azure") => {
                let root = chat.strip_suffix("/v1").unwrap_or(chat);
                if let Ok(list) = self
                    .pages(
                        req,
                        &format!("{root}/deployments?api-version=2022-12-01"),
                        false,
                        Format::Azure,
                    )
                    .await
                {
                    return Some(Ok(list));
                }
                return Some(
                    self.pages(req, &format!("{chat}/models"), false, Format::Azure)
                        .await,
                );
            }
            Some("kilo") => {
                return Some(
                    self.pages(req, &format!("{chat}/models"), false, Format::Kilo)
                        .await,
                );
            }
            Some("clinepass") => {
                if let Ok(list) = self
                    .pages(
                        req,
                        &format!("{chat}/ai/cline/recommended-models"),
                        false,
                        Format::Cline,
                    )
                    .await
                {
                    return Some(Ok(list));
                }
            }
            _ => {}
        }
        None
    }
    async fn protocol_models(
        &self,
        a: &mut Attempt<'_>,
        req: &mut Request<'_>,
    ) -> Result<Union, FetchError> {
        let p = a.provider;
        let ep = &p.endpoints;
        let mut asked = HashSet::new();
        let mut got = HashSet::new();
        let mut out = Union::default();
        let mut dead = vec![];
        let mut codex = None;
        let protocols = protocols(p);
        if protocols == [Messages]
            && ep
                .anthropic
                .as_deref()
                .is_some_and(|b| vendor(b) == Vendor::OpenRouter)
        {
            return Err(FetchError::OpenRouterNamespace);
        }
        for proto in protocols {
            let base = ep.get(proto).unwrap_or_default().trim_end_matches('/');
            let anth = proto == Messages;
            if anth && vendor(base) == Vendor::OpenRouter
                || proto == Gemini && super::vendor::opencode(p).is_some()
            {
                continue;
            }
            let urls = if proto == Gemini {
                vec![format!("{base}/models")]
            } else {
                candidates(base, anth)
            };
            if proto != Gemini
                && let Some(at) = urls.iter().find(|u| got.contains(*u))
            {
                if proto == Responses {
                    codex = Some(at.clone());
                }
                continue;
            }
            let mut failure = None;
            for at in urls {
                let gem = proto == Gemini;
                if !asked.insert((anth, gem, at.clone())) {
                    continue;
                }
                let format = if gem {
                    Format::Gemini
                } else {
                    Format::Standard
                };
                match self.pages(req, &at, anth, format).await {
                    Ok(ms) => {
                        if proto == Responses {
                            codex = Some(at.clone());
                        }
                        if !gem {
                            got.insert(at.clone());
                        }
                        if out.rows.is_empty()
                            && !anth
                            && !gem
                            && at == format!("{base}/v1/models")
                            && !versioned(base)
                        {
                            a.version = Some(base.into());
                            a.save(&format!("{base}/v1"), &ms);
                        } else {
                            a.save(base, &ms);
                        }
                        for m in ms {
                            out.add(m, None);
                        }
                        failure = None;
                        break;
                    }
                    Err(e) => failure = Some(e),
                }
            }
            if let Some(e) = failure {
                dead.push(base);
                a.failures.push(e);
            }
        }
        if out.rows.is_empty() {
            return Err(a.failures.pop().unwrap_or(FetchError::Empty));
        }
        for base in dead {
            if !a.parts.contains_key(base) {
                a.keep(base, &mut out);
            }
        }
        if let Some(at) = codex
            && p.preset.is_none()
            && !p.account_only
            && !out.rows.iter().any(|m| m.codex.is_some())
        {
            self.codex_details(req, &at, a.old, &mut out).await?;
        }
        Ok(out)
    }
    async fn codex_details(
        &self,
        req: &mut Request<'_>,
        at: &str,
        old: &Live,
        out: &mut Union,
    ) -> Result<(), FetchError> {
        let mut at = url(at)?;
        at.query_pairs_mut()
            .append_pair("client_version", "0.169.1");
        let details = self.pages(req, at.as_str(), false, Format::Standard).await;
        for m in details.as_deref().unwrap_or(&old.models) {
            if m.codex.is_some()
                && let Some(&i) = out.positions.get(&m.id)
            {
                let row = &mut out.rows[i];
                row.codex.clone_from(&m.codex);
                if row.context == 0 {
                    row.context = m.context;
                }
                if row.max_context == 0 {
                    row.max_context = m.max_context;
                }
                if row.efforts.is_empty() {
                    row.efforts.clone_from(&m.efforts);
                }
                if row.image_input.is_none() {
                    row.image_input = m.image_input;
                    row.images = m.images;
                    row.inputs.clone_from(&m.inputs);
                }
            }
        }
        Ok(())
    }
}
